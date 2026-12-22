// Greenhouse telemetry: collects readings, smooths them and evaluates
// small alarm rules such as "temp > 30 and humidity < 40".
// This header is followed by a blank line.

#include <algorithm>
#include <cctype>
#include <cmath>
#include <compare>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <functional>
#include <initializer_list>
#include <iostream>
#include <map>
#include <memory>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#define GH_QUIET

/* Number of readings kept per sensor. */
#define GH_DEFAULT_CAPACITY 32

// Throws when a condition does not hold.
// The text may contain braces: { }
#define GH_REQUIRE(cond, text)                 \
    do {                                       \
        if (!(cond)) {                         \
            throw std::invalid_argument(text); \
        }                                      \
    } while (false)

extern "C" {
// Plain C view of a reading, for the firmware.

typedef struct raw_reading {
    std::uint32_t sensor;
    float value;
    void (*release)(void *);
} raw_reading_t;

int gh_checksum(const raw_reading_t *items, int count);
}

namespace greenhouse {

/// Unit of a measured value.
enum class Unit : std::uint8_t {
    Celsius, // °C, not °F
    Percent,
    Lux,
};

class Station;

const char *unit_name(Unit unit);

// Detached: talks about numbers in general.

template <typename T>
concept Numeric = std::integral<T> || std::floating_point<T>;

/**
 * Anything that takes readings, one at a time.
 */
template <typename S, typename T>
concept SinkFor = requires(S sink, const T &item) {
    { sink.accept(item) } -> std::same_as<void>;
    sink.flush();
};

// One measured value.
struct Reading {
    std::uint32_t sensor = 0;
    double value = 0.0;
    Unit unit = Unit::Celsius;
    long tick = 0;

    auto operator<=>(const Reading &) const = default;

    [[nodiscard]] bool plausible() const { return std::isfinite(value); }
};

inline constexpr double kAbsoluteZero = -273.15; // physics, {fixed}
inline constexpr int kMaxSensors = 64;

using ReadingList = std::vector<Reading>;

/// Free operator, for logs.
std::ostream &operator<<(std::ostream &out, const Reading &reading) {
    return out << '#' << reading.sensor << '=' << reading.value << unit_name(reading.unit);
}

namespace detail {

// Primary template: no special name.
template <typename T>
struct TypeLabel {
    static constexpr const char *value = "value";
};

template <>
struct TypeLabel<double> {
    static constexpr const char *value = "double";
};

template <typename T>
struct TypeLabel<std::vector<T>> {
    static constexpr const char *value = "list";
    using element = T;
};

template <Numeric T>
T midpoint(T a, T b) {
    return a + (b - a) / 2;
}

/* Integers round to even. */
template <>
int midpoint<int>(int a, int b) {
    int sum = a + b;
    return sum % 2 == 0 ? sum / 2 : (sum + 1) / 2 / 2 * 2;
}

} // namespace detail

/// Ring buffer with a fixed capacity.
/// The oldest item is overwritten first.
template <typename T, std::size_t Capacity = GH_DEFAULT_CAPACITY>
class Ring {
public:
    using value_type = T;
    typedef std::size_t size_type;

    static constexpr std::size_t capacity = Capacity;
    static const int growth = 0;

    // Read-only iterator over the ring.
    class Cursor {
    public:
        Cursor(const Ring &ring, size_type index) : ring_{&ring}, index_{index} {}

        const T &operator*() const { return (*ring_)[index_]; }
        Cursor &operator++() {
            ++index_;
            return *this;
        }
        bool operator!=(const Cursor &other) const { return index_ != other.index_; }

    private:
        const Ring *ring_;
        size_type index_;
    };

    Ring() = default;
    Ring(std::initializer_list<T> items);
    Ring(const Ring &) = default;
    ~Ring() = default;

    Ring &operator=(const Ring &) = default;

    void push(T item);

    // Any range will do.

    template <typename Range>
        requires std::convertible_to<typename Range::value_type, T>
    void append(const Range &range);

    const T &operator[](size_type index) const;
    explicit operator bool() const { return size_ > 0; }

    size_type size() const noexcept { return size_; }
    Cursor begin() const { return Cursor(*this, 0); }
    Cursor end() const { return Cursor(*this, size_); }

private:
    T items_[Capacity]{};
    size_type head_ = 0; // next free place }
    size_type size_ = 0;
};

template <typename T, std::size_t Capacity>
Ring<T, Capacity>::Ring(std::initializer_list<T> items) {
    for (const T &item : items) {
        push(item);
    }
}

// Overwrites the oldest item when full.
template <typename T, std::size_t Capacity>
void Ring<T, Capacity>::push(T item) {
    items_[head_] = std::move(item);
    head_ = (head_ + 1) % Capacity;
    if (size_ < Capacity) {
        ++size_;
    }
}

template <typename T, std::size_t Capacity>
template <typename Range>
    requires std::convertible_to<typename Range::value_type, T>
void Ring<T, Capacity>::append(const Range &range) {
    for (const auto &item : range) {
        push(static_cast<T>(item));
    }
}

template <typename T, std::size_t Capacity>
const T &Ring<T, Capacity>::operator[](size_type index) const {
    GH_REQUIRE(index < size_, "ring index out of range");
    const size_type first = (head_ + Capacity - size_) % Capacity;
    return items_[(first + index) % Capacity];
}

/// Base of all filters.
class Filter {
public:
    explicit Filter(std::string name);
    virtual ~Filter();

    virtual double apply(double input) = 0;
    virtual void reset() {}

    const std::string &name() const { return name_; }

protected:
    std::string name_;
};

Filter::Filter(std::string name)
    : name_{std::move(name)}
{
}

Filter::~Filter() = default;

// Exponential smoothing.
class Smoother final : public Filter {
public:
    static constexpr double kDefaultWeight = 0.25;

    explicit Smoother(double weight = kDefaultWeight)
        : Filter("smoother"),
          weight_{std::clamp(weight, 0.0, 1.0)},
          state_{} {
    }

    double apply(double input) override {
        if (!state_) {
            state_ = input;
        } else {
            state_ = *state_ + weight_ * (input - *state_);
        }
        return *state_;
    }

    void reset() override { state_.reset(); }

private:
    double weight_;
    std::optional<double> state_;
};

/* Median of the last readings,
   robust against single spikes. */
class Median final : public Filter {
public:
    Median() : Filter("median") {}

    double apply(double input) override;
    void reset() override;

private:
    Ring<double, 5> window_;
};

double Median::apply(double input) {
    window_.push(input);
    std::vector<double> sorted;
    for (const double value : window_) {
        sorted.push_back(value);
    }
    std::sort(sorted.begin(), sorted.end());
    const std::size_t middle = sorted.size() / 2;
    if (sorted.size() % 2 == 1) {
        return sorted[middle];
    }
    return detail::midpoint(sorted[middle - 1], sorted[middle]);
}

void Median::reset() { window_ = {}; }

namespace rules::ast {

struct Node {
    virtual ~Node() = default;
    virtual double eval(const std::map<std::string, double> &values) const = 0;
};

using NodePtr = std::unique_ptr<Node>;

struct Constant : Node {
    explicit Constant(double v) : value(v) {}
    double eval(const std::map<std::string, double> &) const override { return value; }
    double value;
};

struct Variable : Node {
    explicit Variable(std::string n) : name(std::move(n)) {}

    double eval(const std::map<std::string, double> &values) const override {
        const auto found = values.find(name);
        if (found == values.end()) {
            throw std::out_of_range("unknown name '" + name + "'");
        }
        return found->second;
    }

    std::string name;
};

struct Binary : Node {
    enum class Op { Less, Greater, And, Or };

    Binary(Op o, NodePtr l, NodePtr r)
        : op(o), left(std::move(l)), right(std::move(r)) {}

    double eval(const std::map<std::string, double> &values) const override;

    Op op;
    NodePtr left, right;
};

double Binary::eval(const std::map<std::string, double> &values) const {
    const double a = left->eval(values);
    // Short circuit, "and" binds { tighter } than "or".
    if (op == Op::And && a == 0.0) {
        return 0.0;
    }
    if (op == Op::Or && a != 0.0) {
        return 1.0;
    }
    const double b = right->eval(values);
    switch (op) {
    case Op::Less:
        return a < b ? 1.0 : 0.0;
    case Op::Greater:
        return a > b ? 1.0 : 0.0;
    case Op::And:
    case Op::Or:
        return b != 0.0 ? 1.0 : 0.0;
    }
    return 0.0;
}

} // namespace rules::ast

namespace rules {

/// Text shown by the console, contains no real code.
const char *const kHelp = R"help(
struct Example {
    rule: temp > 30 and humidity < 40   // comment inside a string
)help";

// Recursive descent parser for alarm rules.
class Parser {
public:
    explicit Parser(std::string_view source) : source_(source) {}

    ast::NodePtr parse();

private:
    ast::NodePtr parse_or();
    ast::NodePtr parse_and();
    ast::NodePtr parse_comparison();
    ast::NodePtr parse_atom();

    void skip_blanks() {
        while (pos_ < source_.size() && std::isspace(static_cast<unsigned char>(source_[pos_]))) {
            ++pos_;
        }
    }

    bool take(std::string_view word);

    std::string_view source_;
    std::size_t pos_ = 0;
};

ast::NodePtr Parser::parse() {
    auto tree = parse_or();
    skip_blanks();
    GH_REQUIRE(pos_ == source_.size(), "unexpected text after the rule");
    return tree;
}

bool Parser::take(std::string_view word) {
    skip_blanks();
    if (source_.substr(pos_, word.size()) != word) {
        return false;
    }
    pos_ += word.size();
    return true;
}

ast::NodePtr Parser::parse_or() {
    auto left = parse_and();
    while (take("or")) {
        left = std::make_unique<ast::Binary>(ast::Binary::Op::Or, std::move(left), parse_and());
    }
    return left;
}

ast::NodePtr Parser::parse_and() {
    auto left = parse_comparison();
    while (take("and")) {
        left = std::make_unique<ast::Binary>(ast::Binary::Op::And, std::move(left), parse_comparison());
    }
    return left;
}

ast::NodePtr Parser::parse_comparison() {
    auto left = parse_atom();
    if (take("<")) {
        return std::make_unique<ast::Binary>(ast::Binary::Op::Less, std::move(left), parse_atom());
    }
    if (take(">")) {
        return std::make_unique<ast::Binary>(ast::Binary::Op::Greater, std::move(left), parse_atom());
    }
    return left;
}

// Numbers, names and parentheses.
ast::NodePtr Parser::parse_atom() {
    // Collects characters as long as the test holds.
    struct Scanner {
        std::string_view text;
        std::size_t &pos;

        std::string run(const std::function<bool(char)> &test) {
            const std::size_t start = pos;
            while (pos < text.size() && test(text[pos])) {
                ++pos;
            }
            return std::string(text.substr(start, pos - start));
        }
    };

    if (take("(")) {
        auto inner = parse_or();
        GH_REQUIRE(take(")"), "missing ')' in rule");
        return inner;
    }
    skip_blanks();
    Scanner scanner{source_, pos_};
    const auto is_digit = [](char c) { return (c >= '0' && c <= '9') || c == '.'; };
    const std::string number = scanner.run(is_digit);
    if (!number.empty()) {
        return std::make_unique<ast::Constant>(std::stod(number));
    }
    const std::string word = scanner.run([](char c) {
        return std::isalpha(static_cast<unsigned char>(c)) != 0 || c == '_';
    });
    GH_REQUIRE(!word.empty() && word != "{", "value expected");
    return std::make_unique<ast::Variable>(word);
}

} // namespace rules

namespace {
int open_stations = 0;

// Start values for a station that has no configuration.

struct StationDefaults {
    int sensors;
    double weight;
} station_defaults = {
    4,
    0.5,
};

/// Checks a sensor number.
bool valid_sensor(std::uint32_t sensor) { return sensor < kMaxSensors; }

} // namespace

/// Owns the filters and the rules of one greenhouse.
class [[nodiscard]] Station {
public:
    using Listener = std::function<void(const std::string &)>;

    struct Alarm {
        std::string label;
        rules::ast::NodePtr condition;
        bool active = false;

        bool update(bool now);
    };

    explicit Station(std::string name);
    Station(const Station &) = delete;
    ~Station();

    Station &operator=(const Station &) = delete;

    // Adds a filter behind the existing ones.
    template <std::derived_from<Filter> F, typename... Args>
    F &add_filter(Args &&...args) {
        auto filter = std::make_unique<F>(std::forward<Args>(args)...);
        F &reference = *filter;
        filters_.push_back(std::move(filter));
        return reference;
    }

    void add_rule(std::string label, std::string_view source);
    void on_alarm(Listener listener) { listener_ = std::move(listener); }

    void accept(const Reading &reading);
    void flush();

    static int open_count();

private:
    struct Impl;

    std::string name_;
    std::vector<std::unique_ptr<Filter>> filters_;
    std::vector<Alarm> alarms_;
    Listener listener_;
    std::unique_ptr<Impl> impl_;
};

struct Station::Impl {
    std::map<std::string, double> latest;
    Ring<Reading> history;

    static std::string key_for(const Reading &reading) {
        switch (reading.unit) {
        case Unit::Celsius:
            return "temp";
        case Unit::Percent:
            return "humidity";
        case Unit::Lux:
            return "light";
        }
        return "other";
    }
};

bool Station::Alarm::update(bool now) {
    const bool raised = now && !active;
    active = now;
    return raised;
}

Station::Station(std::string name)
    : name_{std::move(name)},
      listener_{[](const std::string &text) { std::cerr << text << "\n"; }},
      impl_{std::make_unique<Impl>()}
{
    ++open_stations;
    add_filter<Smoother>(station_defaults.weight);
}

Station::~Station() { --open_stations; }

int Station::open_count() { return open_stations; }

void Station::add_rule(std::string label, std::string_view source) {
    rules::Parser parser{source};
    alarms_.push_back(Alarm{std::move(label), parser.parse(), false});
}

// Runs one reading through all filters and checks the rules.
void Station::accept(const Reading &reading) {
    if (!reading.plausible() || !valid_sensor(reading.sensor)) {
        return;
    }
    Reading smoothed = reading;
    for (const auto &filter : filters_) {
        smoothed.value = filter->apply(smoothed.value);
    }
    impl_->history.push(smoothed);
    impl_->latest[Impl::key_for(smoothed)] = smoothed.value;

    for (Alarm &alarm : alarms_) {
        bool now = false;
        try {
            now = alarm.condition->eval(impl_->latest) != 0.0;
        } catch (const std::out_of_range &) {
            continue; // not every value is known yet
        }
        if (alarm.update(now)) {
            std::ostringstream text;
            text << "Achtung, " << name_ << ": " << alarm.label << " {" << smoothed << "}";
            listener_(text.str());
        }
    }
}

void Station::flush() {
    for (const auto &filter : filters_) {
        filter->reset();
    }
}

static_assert(SinkFor<Station, Reading>);

const char *unit_name(Unit unit) {
    switch (unit) {
    case Unit::Celsius: return "°C";
    case Unit::Percent: return "%";
    case Unit::Lux: return " lx";
    }
    return "?";
}

} // namespace greenhouse

int gh_checksum(const raw_reading_t *items, int count) {
    unsigned sum = 0;
    for (int i = 0; i < count; ++i) {
        sum = sum * 31u + items[i].sensor;
    }
    return static_cast<int>(sum & 0x7fffffffu);
}

// Entry point: a short simulated afternoon.
int main() {
    greenhouse::Station station{"Haus Süd"};
    station.add_filter<greenhouse::Median>();
    station.add_rule("too hot and dry", "temp > 30 and humidity < 40");

    for (long tick = 0; tick < 20; ++tick) {
        const double heat = 24.0 + static_cast<double>(tick);
        station.accept({1, heat, greenhouse::Unit::Celsius, tick});
        station.accept({2, 55.0 - heat / 2, greenhouse::Unit::Percent, tick});
    }
    station.flush();
    return greenhouse::Station::open_count() == 1 ? 0 : 1;
}
