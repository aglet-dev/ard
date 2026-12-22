/*
 * Greenhouse climate controller: readings come in, rules look at them,
 * and commands for vents, lamps and pumps go out.
 */
package demo.greenhouse;

import java.lang.annotation.ElementType;
import java.lang.annotation.Retention;
import java.lang.annotation.RetentionPolicy;
import java.lang.annotation.Target;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.Deque;
import java.util.EnumMap;
import java.util.Iterator;
import java.util.List;
import java.util.Map;
import java.util.NoSuchElementException;
import java.util.Objects;
import java.util.Optional;
import java.util.TreeMap;
import java.util.function.Consumer;
import java.util.function.Function;
import java.util.function.Predicate;

/** Marks code that is called from the timer thread. */
@Retention(RetentionPolicy.RUNTIME)
@Target({
    ElementType.METHOD,
    ElementType.CONSTRUCTOR,
    ElementType.TYPE
})
@interface TimerThread {
}

// A plain comment is no documentation.
@interface Experimental {}

/**
 * What a sensor can measure.
 *
 * <p>The unit is only used for output, e.g. {@code 21.5 °C}.
 */
enum Quantity {
    TEMPERATURE("°C", -20, 60),
    /** Relative humidity. */
    HUMIDITY("%", 0, 100),

    /** Light needs a different output: large numbers are shortened. */
    LIGHT("lx", 0, 120_000) {
        @Override
        String format(double value) {
            if (value >= 1000) {
                return String.format("%.1f klx", value / 1000);
            }
            return super.format(value);
        }

        // Darkness is always fine.
        @Override
        boolean plausible(double value) {
            return value == 0 || super.plausible(value);
        }
    },
    SOIL_MOISTURE("%", 0, 100) { @Override String format(double v) { return Math.round(v) + " % (soil)"; } };

    private static final Map<String, Quantity> BY_NAME = new TreeMap<>(String.CASE_INSENSITIVE_ORDER);

    static {
        for (Quantity q : values()) {
            BY_NAME.put(q.name(), q);
        }
    }

    private final String unit;
    private final double min;
    private final double max; /** This one stands behind code. */
    Quantity(String unit, double min, double max) {
        this.unit = unit;
        this.min = min;
        this.max = max;
    }

    /** Finds a quantity by its name, in any case. */

    static Optional<Quantity> parse(String name) {
        return Optional.ofNullable(BY_NAME.get(name.trim()));
    }

    String format(double value) {
        return String.format("%.1f %s", value, unit);
    }

    boolean plausible(double value) {
        return value >= min && value <= max;
    }
}

/** One measured value. */
record Reading(String sensor, Quantity quantity, double value, long second)
        implements Comparable<Reading> {

    /** Sorts by time, then by sensor. */
    static final Comparator<Reading> ORDER = Comparator
            .comparingLong(Reading::second)
            .thenComparing(Reading::sensor);

    /** Checks the parts. */
    Reading {
        Objects.requireNonNull(sensor, "sensor");
        Objects.requireNonNull(quantity, "quantity");
        if (second < 0) {
            throw new IllegalArgumentException("negative time: {" + second + "}");
        }
    }

    Reading(String sensor, Quantity quantity, double value) {
        this(sensor, quantity, value, 0L);
    }

    @Override
    public int compareTo(Reading other) {
        return ORDER.compare(this, other);
    }

    /* A block comment, but not a doc comment. */
    @Override
    public String toString() {
        return sensor + "@" + second + "s: " + quantity.format(value);
    }
}

/**
 * Something the controller wants a device to do.
 */
sealed interface Command permits Command.Open, Command.Switch, Command.Pump, Command.Nothing {

    /** Highest priority. */
    int URGENT = 100;

    int NORMAL = 10;

    /** The name of the device. */
    String device();

    default int priority() {
        return NORMAL;
    }

    /** Opens a vent by some percent. */
    record Open(String device, int percent) implements Command {
        public Open {
            percent = Math.max(0, Math.min(100, percent));
        }
    }

    record Switch(String device, boolean on) implements Command {}

    // Water is urgent.
    record Pump(
            String device,
            double litres
    ) implements Command {
        @Override
        public int priority() {
            return litres > 5 ? URGENT : NORMAL + 1;
        }
    }

    /** Does nothing, politely. */
    final class Nothing implements Command {
        static final Nothing INSTANCE = new Nothing();

        private Nothing() {}

        @Override public String device() { return "-"; }
    }

    static Command nothing() {
        return Nothing.INSTANCE;
    }

    private static String quote(String text) {
        return '"' + text.replace("\"", "\\\"") + '"';
    }

    /**
     * A line for the log.
     *
     * @param command any command
     * @return text such as {@code open "north" 40 %}
     */
    static String describe(Command command) {
        if (command instanceof Open open) {
            return "open " + quote(open.device()) + " " + open.percent() + " %";
        } else if (command instanceof Switch sw) {
            return "switch " + quote(sw.device()) + (sw.on() ? " on" : " off");
        } else if (command instanceof Pump pump) {
            return "pump " + quote(pump.device()) + " " + pump.litres() + " l";
        }
        return "nothing";
    }
}

/** A bounded buffer that forgets its oldest elements. */
class RingBuffer<T extends Comparable<? super T>> implements Iterable<T> {

    /** Used when no capacity is given. */
    // Power of two, although nothing depends on it.
    public static final int DEFAULT_CAPACITY = 64;

    private final Object[] slots;
    private int start;
    private int size;

    RingBuffer() {
        this(DEFAULT_CAPACITY);
    }

    /**
     * Creates an empty buffer.
     *
     * @param capacity at least 1
     */
    RingBuffer(int capacity) {
        if (capacity < 1) {
            throw new IllegalArgumentException("capacity } must be positive {");
        }
        slots = new Object[capacity];
    }

    /** Adds one element. */
    void add(T element) {
        int end = (start + size) % slots.length;
        slots[end] = element;
        if (size < slots.length) {
            size++;
        } else {
            start = (start + 1) % slots.length;
        }
    }

    /** Adds many elements. */
    @SafeVarargs
    final void add(T first, T... more) {
        add(first);
        for (T element : more) {
            add(element);
        }
    }

    @SuppressWarnings("unchecked")
    T get(int index) {
        if (index < 0 || index >= size) {
            throw new IndexOutOfBoundsException(index);
        }
        return (T) slots[(start + index) % slots.length];
    }

    int size() { return size; }

    @Override
    public Iterator<T> iterator() {
        return new Iterator<>() {
            private int next;

            @Override
            public boolean hasNext() {
                return next < size;
            }

            /** The next element, oldest first. */
            @Override
            public T next() {
                if (!hasNext()) {
                    throw new NoSuchElementException();
                }
                return get(next++);
            }
        };
    }

    <R extends Comparable<? super R>> RingBuffer<R> map(
            Function<? super T, ? extends R> mapper,
            int capacity) {
        RingBuffer<R> result = new RingBuffer<>(capacity);
        for (T element : this) {
            result.add(mapper.apply(element));
        }
        return result;
    }
}

/** Turns readings into commands. */
@FunctionalInterface
interface Rule {
    /** Never does anything. */
    Rule IDLE = new Rule() {
        @Override
        public Command apply(Reading reading) {
            return Command.nothing();
        }

        @Override
        public String toString() {
            return "idle";
        }
    };

    Command apply(Reading reading);

    /** Limits a rule to some readings. */
    default Rule when(Predicate<? super Reading> condition) {
        return reading -> condition.test(reading) ? apply(reading) : Command.nothing();
    }

    static Rule threshold(Quantity quantity, double limit, Function<Double, Command> action) {
        return new Rule() {
            @Override
            public Command apply(Reading reading) {
                if (reading.quantity() != quantity || reading.value() <= limit) {
                    return Command.nothing();
                }
                return action.apply(reading.value() - limit);
            }
        };
    }
}

/** Thrown for lines that make no sense. */
class ParseException extends Exception {
    private static final long serialVersionUID = 1L;

    ParseException(String message, int line) {
        super(message + " (line " + line + ")");
    }

    ParseException(String message, int line, Throwable cause) {
        this(message, line);
        initCause(cause);
    }
}

/** Reads lines such as {@code 120;north;temperature;23.5}. */
final class ReadingParser {

    /*
     * The format. Not a doc comment, so it is not attached.
     */
    private static final String SEPARATOR = ";";

    static final String HELP = """
            Every line has four fields {
              second ; sensor ; quantity ; value
            }
            Lines that start with "#" are comments. class Foo { void bar() {
            """;

    private ReadingParser() {
        throw new AssertionError("no instances");
    }

    /** Parses a whole text. */
    static List<Reading> parse(String text) throws ParseException {
        /** Splits, trims and counts. */
        class Cursor {
            private final String[] lines = text.split("\n");
            private int index = -1;

            boolean advance() {
                while (++index < lines.length) {
                    String line = lines[index].strip();
                    if (!line.isEmpty() && !line.startsWith("#")) {
                        return true;
                    }
                }
                return false;
            }

            /** The current line. */
            String line() { return lines[index].strip(); }

            int number() {
                return index + 1;
            }
        }

        Cursor cursor = new Cursor();
        List<Reading> readings = new ArrayList<>();
        while (cursor.advance()) {
            readings.add(parse(cursor.line(), cursor.number()));
        }
        Collections.sort(readings);
        return readings;
    }

    /**
     * Parses one line.
     */
    @SuppressWarnings({
        "java:S1166", // the cause is kept
        "java:S1130"
    })
    static Reading parse(
            final String line,
            final int number
    ) throws ParseException {
        record Fields(String second, String sensor, String quantity, String value) {
            static Fields of(String[] parts) {
                return new Fields(parts[0], parts[1], parts[2], parts[3]);
            }
        }

        String[] parts = line.split(SEPARATOR, -1);
        if (parts.length != 4) {
            throw new ParseException("expected 4 fields, found " + parts.length, number);
        }
        for (int i = 0; i < parts.length; i++) {
            parts[i] = parts[i].strip();
        }
        Fields fields = Fields.of(parts);
        Optional<Quantity> quantity = Quantity.parse(fields.quantity());
        if (quantity.isEmpty()) {
            throw new ParseException("unknown quantity '" + fields.quantity() + "'", number);
        }
        try {
            double value = Double.parseDouble(fields.value());
            if (!quantity.get().plausible(value)) {
                throw new ParseException("implausible value " + value, number);
            }
            return new Reading(fields.sensor(), quantity.get(), value, Long.parseLong(fields.second()));
        } catch (NumberFormatException e) {
            throw new ParseException("not a number", number, e);
        }
    }
}

/** Collects numbers per quantity. */
class Statistics {

    /** Running values of one quantity. */
    static class Summary {
        private int count;
        private double sum;
        private double lowest = Double.POSITIVE_INFINITY;
        private double highest = Double.NEGATIVE_INFINITY;

        void add(double value) {
            count++;
            sum += value;
            lowest = Math.min(lowest, value);
            highest = Math.max(highest, value);
        }

        double mean() {
            return count == 0 ? Double.NaN : sum / count;
        }
    }

    private final Map<Quantity, Summary> summaries = new EnumMap<>(Quantity.class);

    void add(Reading reading) {
        summaries.computeIfAbsent(reading.quantity(), q -> new Summary()).add(reading.value());
    }

    /** One line per quantity; the arrow is a real “→”. */
    String report() {
        StringBuilder out = new StringBuilder();
        for (Map.Entry<Quantity, Summary> entry : summaries.entrySet()) {
            Quantity quantity = entry.getKey();
            Summary summary = entry.getValue();
            out.append(quantity.name().toLowerCase())
                    .append(": ")
                    .append(quantity.format(summary.lowest))
                    .append(" → ")
                    .append(quantity.format(summary.highest))
                    .append(", Ø ")
                    .append(quantity.format(summary.mean()))
                    .append('\n');
        }
        return out.toString();
    }
}

/**
 * The controller itself.
 */
@TimerThread
class Controller implements AutoCloseable {

    /** States of the controller. */
    enum State { IDLE, RUNNING, CLOSED }

    /** Is told about everything. */
    interface Listener {
        void onCommand(Command command);

        /** Called once, at the end. */
        default void onClose() {}
    }

    /** Builds controllers. */
    static final class Builder {
        private final List<Rule> rules = new ArrayList<>();
        private int history = RingBuffer.DEFAULT_CAPACITY;

        Builder rule(Rule rule) {
            rules.add(rule);
            return this;
        }

        Builder rule(Quantity quantity, double limit, Function<Double, Command> action) {
            return rule(Rule.threshold(quantity, limit, action));
        }

        Controller build() {
            return new Controller(rules, history);
        }
    }

    private final List<Rule> rules;
    private final RingBuffer<Reading> history;
    private final Statistics statistics = new Statistics();
    private final Deque<Command> pending = new ArrayDeque<>();
    private final List<Listener> listeners = new ArrayList<>();
    private State state = State.IDLE;

    private final Listener printer = new Listener() {
        @Override
        public void onCommand(Command command) {
            System.out.println("  " + Command.describe(command));
        }
    };

    private Controller(List<Rule> rules, int history) {
        this.rules = List.copyOf(rules);
        this.history = new RingBuffer<>(history);
        listeners.add(printer);
    }

    void listen(Listener listener) {
        listeners.add(listener);
    }

    /** Runs all rules on one reading. */
    @TimerThread
    @Experimental // comment behind an annotation
    void accept(Reading reading) {
        if (state == State.CLOSED) {
            throw new IllegalStateException("closed");
        }
        state = State.RUNNING;
        history.add(reading);
        statistics.add(reading);
        for (Rule rule : rules) {
            Command command = rule.apply(reading);
            if (command == Command.nothing()) {
                continue; // } not the end
            }
            if (command.priority() > Command.NORMAL) {
                pending.addFirst(command);
            } else {
                pending.addLast(command);
            }
        }
        flush();
    }

    /** Compares the first with the last reading of a sensor. */

    // The doc comment above is detached.
    double trend(String sensor) {
        interface Matcher {
            boolean matches(Reading reading);
        }
        enum Side { FIRST, LAST }

        Matcher matcher = reading -> reading.sensor().equals(sensor);
        Map<Side, Double> found = new EnumMap<>(Side.class);
        for (Reading reading : history) {
            if (matcher.matches(reading)) {
                found.putIfAbsent(Side.FIRST, reading.value());
                found.put(Side.LAST, reading.value());
            }
        }
        if (found.isEmpty()) {
            return 0;
        }
        return found.get(Side.LAST) - found.get(Side.FIRST);
    }

    private void flush() {
        Consumer<Command> all = command -> {
            for (Listener listener : listeners) {
                listener.onCommand(command);
            }
        };
        while (!pending.isEmpty()) {
            all.accept(pending.removeFirst());
        }
    }

    Statistics statistics() { return statistics; }

    @Override
    public void close() {
        state = State.CLOSED;
        listeners.forEach(Listener::onClose);
    }
}

class GreenhouseDemo {
    private static final String INPUT = "# morning\n"
            + "60;north;temperature;19.5\n"
            + "120;north;temperature;27.25\n"
            + "130;roof;light;54000\n"
            + "180;bed 1;soil_moisture;12\n";

    public static void main(String[] args) throws Exception {
        final int[] count = {0};
        Controller.Builder builder = new Controller.Builder()
                .rule(Quantity.TEMPERATURE, 25, over -> new Command.Open("north", (int) (over * 20)))
                .rule(Quantity.LIGHT, 50_000, over -> new Command.Switch("lamps", false))
                .rule(Rule.IDLE.when(reading -> reading.value() < 0));
        try (Controller controller = builder.build()) {
            controller.listen(new Controller.Listener() {
                @Override
                public void onCommand(Command command) {
                    count[0]++;
                }

                @Override
                public void onClose() {
                    System.out.println("Closed after " + count[0] + " commands – tschüß!");
                }
            });
            for (Reading reading : ReadingParser.parse(INPUT)) {
                System.out.println(reading);
                controller.accept(reading);
            }
            System.out.printf("trend: %+.2f%n", controller.trend("north"));
            System.out.print(controller.statistics().report());
        }
    }
}
