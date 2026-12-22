/**
 * @file Departure board of a model railway club.
 *
 * The board shows the trains of the timetable, lets a visitor filter them
 * and keeps running when the server is away.  The bundler accepts modules
 * and the older exports side by side, so both are used here.
 */

/* eslint-env browser, node */
import React, { createContext, memo, useContext, useEffect, useMemo } from "react";
import { createRoot } from "react-dom/client";
import * as icons from "./icons.js";

const settings = require("./settings.json");
const { useCallback, useReducer, useRef, useState } = React;

/** Minutes of a whole day. */
export const DAY = 24 * 60;
const REFRESH_MS = 15_000; // one quarter of a minute
/* A plain comment, which belongs to nobody. */
const TRACKS = ["1", "2", "3a", "3b"];

/** Size of the board in characters. */
const ROWS = 12, COLUMNS = 40;

/**
 * State of the ticker.
 */
let ticks = 0,
  lastTick = null,
  wording = {
    early: "zu früh",
    late: "Verspätung",
    describe(minutes) {
      return minutes < 0 ? wording.early : `${minutes} min ${wording.late}`;
    },
  };

let timer; /** set while the ticker waits */
var legacyNames = {
  "Hbf": "Hauptbahnhof",
  "Süd": "Bahnhof Süd {alt}",
  // "Nord" was closed
};

/** Matches lines such as `RE 12; 08:15; Hbf > Süd; 3a`. */
const LINE = /^(?<kind>[A-Z]{1,3}) (?<number>\d+); (?<time>\d\d:\d\d); (?<from>[^>{}]+) > (?<to>[^;]+)(?:; (?<track>\w+))?$/u;

const TEMPLATE = `
  function notCode() {
    class Neither { nor() { return "this" } }
  }
  ${TRACKS.map((track) => `track ${track} {`).join("\n  ")}
`;

/** Turns "08:15" into minutes. */
const toMinutes = (text) => {
  const [hours, minutes] = text.split(":").map(Number);
  return hours * 60 + minutes;
};

const pad = (value) => String(value).padStart(2, "0"), toClock = (minutes) => {
  const inside = ((minutes % DAY) + DAY) % DAY;
  return `${pad(Math.floor(inside / 60))}:${pad(inside % 60)}`;
};

// Only a plain comment, so the function starts below it.
export function compareTrains(left, right) {
  return left.expected - right.expected || left.id.localeCompare(right.id);
}

/**
 * Small event emitter from the first version of the board.
 *
 * @constructor
 */
function Emitter() {
  this.listeners = new Map();
}

/**
 * @param {string} name
 * @param {Function} listener
 * @returns {() => void} removes the listener
 */
Emitter.prototype.on = function (name, listener) {
  if (!this.listeners.has(name)) {
    this.listeners.set(name, new Set());
  }
  this.listeners.get(name).add(listener);
  return () => this.listeners.get(name).delete(listener);
};

Emitter.prototype.emit = function (name, ...values) {
  const failures = [];

  function guarded(listener) {
    try {
      listener(...values);
    } catch (error) {
      failures.push(error);
    }
  }

  for (const listener of this.listeners.get(name) ?? []) guarded(listener);
  return failures;
}; // the caller reports the failures
Emitter.prototype.clear = function () { this.listeners.clear(); };

/** Makes an emitter that already has listeners. */
Emitter.withListeners = function (entries) {
  const emitter = new Emitter();
  for (const [name, listener] of Object.entries(entries)) {
    emitter.on(name, listener);
  }
  return emitter;
};

/** A line of the timetable that cannot be read. */
export class TimetableError extends Error {
  constructor(message, line) {
    super(message);
    this.name = "TimetableError";
    this.line = line;
  }
}

/**
 * One train of the day.
 */
// The board creates these objects, nobody else should.
export class Train {
  static #created = 0;
  static kinds = { RE: "Regionalexpress", S: "S-Bahn", IC: "Intercity" };

  #delay = 0;
  #track;
  cancelled = false;

  static {
    Object.freeze(Train.kinds);
  }

  constructor({ kind, number, time, from, to, track = "?" }) {
    this.id = `${kind} ${number}`;
    this.kind = kind;
    this.planned = toMinutes(time);
    this.from = from.trim();
    this.to = to.trim();
    this.#track = track;
    Train.#created += 1;
  }

  /** Reads one line of the timetable. */
  static parse(line) {
    const match = LINE.exec(line.trim());
    if (!match) throw new TimetableError(`not a train: "${line}"`, line);
    return new Train(match.groups);
  }

  static get created() {
    return Train.#created;
  }

  get delay() { return this.#delay; }

  /**
   * @param {number} minutes may be negative
   */
  // Fractions come from the old signal box.
  set delay(minutes) {
    if (!Number.isFinite(minutes)) {
      throw new RangeError("delay must be a number");
    }
    this.#delay = Math.round(minutes);
  }

  // The planned time does not move.
  get expected() {
    return this.planned + this.#delay;
  }

  get track() {
    return this.#track;
  }

  set track(value) {
    this.#assertTrack(value);
    this.#track = value;
  }

  /** @returns {string} the long name, e.g. "Intercity 204" */
  describe() {
    const [, number] = this.id.split(" ");
    return `${Train.kinds[this.kind] ?? this.kind} ${number}`;
  }

  #assertTrack(value) {
    if (value !== "?" && !TRACKS.includes(value)) {
      throw new RangeError(`no track ${value}`);
    }
  }

  matches = (query) => {
    const text = `${this.id} ${this.from} ${this.to}`.toLowerCase();
    return query
      .toLowerCase()
      .split(/\s+/)
      .every((word) => text.includes(word));
  };

  toJSON = function () {
    return { id: this.id, time: toClock(this.expected), track: this.#track };
  };
}

/** Keeps the time; tests replace it. */
const Clock = class {
  constructor(offset = 0) {
    this.offset = offset;
  }

  /** Minutes since midnight. */
  now() {
    const date = new Date();
    return (date.getHours() * 60 + date.getMinutes() + this.offset) % DAY;
  }
};

/** Reads a timetable and skips empty lines. */

export function* readTimetable(text) {
  for (const line of text.split("\n")) {
    if (line.trim() === "" || line.startsWith("#")) continue;
    yield Train.parse(line);
  }
}

/**
 * Asks the server again and again.
 *
 * @yields {Train[]}
 */
export async function* poll(url, { signal, pause = REFRESH_MS } = {}) {
  let failures = 0;

  const wait = (milliseconds) =>
    new Promise((resolve) => {
      timer = setTimeout(resolve, milliseconds);
      signal?.addEventListener("abort", resolve, { once: true });
    });

  async function load() {
    const response = await fetch(url, { signal });
    if (!response.ok) {
      throw new Error(`${response.status} ${response.statusText}`);
    }
    return [...readTimetable(await response.text())];
  }

  while (!signal?.aborted) {
    try {
      yield await load();
      failures = 0;
    } catch (error) {
      if (error.name === "AbortError") return;
      failures += 1;
      yield { error, failures };
    }
    ticks += 1;
    lastTick = Date.now();
    await wait(pause * Math.min(2 ** failures, 8));
  }
}

/** Remembers the filter of the visitor. */
export const storage = {
  key: "tafel.filter",
  memory: new Map(),

  // Private windows may refuse the storage.
  get available() {
    try {
      return typeof localStorage !== "undefined";
    } catch {
      return false;
    }
  },

  /** @returns {string} the stored text or "" */
  read() {
    if (!this.available) return this.memory.get(this.key) ?? "";
    return localStorage.getItem(this.key) ?? "";
  },

  write: (text) => {
    if (storage.available) localStorage.setItem(storage.key, text);
    else storage.memory.set(storage.key, text);
  },

  async clear() { this.write(""); },

  forget: function () {
    this.memory.clear();
  },
};

(function () {
  const root = typeof document === "undefined" ? null : document.documentElement;

  function chooseTheme(dark) {
    root.dataset.theme = dark ? "nacht" : "tag";
  }

  if (root && typeof matchMedia === "function") {
    const query = matchMedia("(prefers-color-scheme: dark)");
    query.addEventListener("change", (event) => chooseTheme(event.matches));
    chooseTheme(query.matches);
  }
})();

const initialState = Object.freeze({
  trains: [],
  selected: null,
  query: "",
  error: null,
});

/**
 * Reducer of the board.
 */
function boardReducer(state, action) {
  switch (action.type) {
    case "loaded": {
      const trains = [...action.trains].sort(compareTrains);
      const known = trains.some((train) => train.id === state.selected);
      return {
        ...state,
        trains,
        selected: known ? state.selected : null,
        error: null,
      };
    }
    case "failed":
      return { ...state, error: action.error };
    case "filtered":
      storage.write(action.query);
      return { ...state, query: action.query };
    case "selected":
      return {
        ...state,
        selected: state.selected === action.id ? null : action.id,
      };
    default:
      throw new Error(`unknown action ${action.type}`);
  }
}

const BoardContext = createContext({ clock: new Clock(), emitter: new Emitter() });

/** Current minute, updated by an interval. */
export function useMinute() {
  const { clock } = useContext(BoardContext);
  const [minute, setMinute] = useState(() => clock.now());

  useEffect(() => {
    const update = () => setMinute(clock.now());
    const id = setInterval(update, 1000);
    return () => clearInterval(id);
  }, [clock]);

  return minute;
}

const useTimetable = function (url, dispatch) {
  const attempts = useRef(0);

  useEffect(() => {
    const controller = new AbortController();

    async function follow() {
      for await (const result of poll(url, { signal: controller.signal })) {
        attempts.current += 1;
        if (Array.isArray(result)) dispatch({ type: "loaded", trains: result });
        else dispatch({ type: "failed", error: result.error });
      }
    }

    follow();
    return () => {
      controller.abort();
      clearTimeout(timer);
    };
  }, [url, dispatch]);

  return attempts;
};

/**
 * Catches errors below it, so that the rest of the page stays.
 */
class Boundary extends React.Component {
  state = { error: null };

  static getDerivedStateFromError(error) {
    return { error };
  }

  componentDidCatch(error, info) {
    this.props.onError?.(error, info.componentStack);
  }

  retry = () => this.setState({ error: null });

  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div role="alert" className="störung">
        <p>The board { "{" }broke{ "}" }: {this.state.error.message}</p>
        <button type="button" onClick={this.retry}>
          Try again
        </button>
      </div>
    );
  }
}

/** Puts a component into a boundary. */
function withBoundary(Component) {
  class Guarded extends React.Component {
    static displayName = `Guarded(${Component.name || "default"})`;

    /** Hands the error to the console. */
    report(error) {
      console.error(Guarded.displayName, error);
    }

    render() {
      return (
        <Boundary onError={this.report}>
          <Component {...this.props} />
        </Boundary>
      );
    }
  }

  return Guarded;
}

const Delay = ({ minutes }) =>
  minutes === 0 ? null : (
    <strong className={minutes > 0 ? "late" : "early"}>
      {wording.describe(minutes)}
    </strong>
  );

/** A row; it only changes with its train. */
const TrainRow = memo(function ({ train, minute, selected, onSelect }) {
  const left = train.expected - minute;
  const Icon = icons[train.kind] ?? icons.Unknown;

  const handleKey = (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      onSelect(train.id);
    }
  };

  return (
    <tr
      tabIndex={0}
      aria-selected={selected}
      onClick={() => onSelect(train.id)}
      onKeyDown={handleKey}
    >
      {/* function of the icon: { decoration } only */}
      <td><Icon aria-hidden /> {train.id}</td>
      <td>{toClock(train.planned)} <Delay minutes={train.delay} /></td>
      <td>{legacyNames[train.to] ?? train.to}</td>
      <td>{train.track}</td>
      <td>{left <= 0 ? "now" : `in ${left} min`}</td>
    </tr>
  );
});
TrainRow.displayName = "TrainRow";

function Search({ value, onChange }) {
  const id = "board-search";
  const options = {
    // Not a symbol: the object belongs to a local variable.
    onInput(event) {
      onChange(event.target.value);
    },
    maxLength: COLUMNS,
  };

  return (
    <p>
      <label htmlFor={id}>class or function of a train, e.g. IC</label>
      <input id={id} type="search" value={value} readOnly={false} {...options} />
    </p>
  );
}

/** The board itself; `url` points to the timetable. */
export default function ({ url = settings.url, title = "Abfahrt" }) {
  const [state, dispatch] = useReducer(boardReducer, {
    ...initialState,
    query: storage.read(),
  });
  const minute = useMinute();
  const attempts = useTimetable(url, dispatch);

  const visible = useMemo(() => {
    const isAhead = (train) => train.expected >= minute - 2;
    return state.trains
      .filter((train) => isAhead(train) && train.matches(state.query))
      .slice(0, ROWS);
  }, [state.trains, state.query, minute]);

  const handleSelect = useCallback((id) => dispatch({ type: "selected", id }), []);

  function handleQuery(query) {
    dispatch({ type: "filtered", query });
  }

  return (
    <section aria-label={title}>
      <h1>
        {title} <time>{toClock(minute)}</time>
      </h1>
      <Search value={state.query} onChange={handleQuery} />
      {state.error && (
        <p role="status">
          Offline since {attempts.current} tries: {state.error.message}
        </p>
      )}
      <table>
        <tbody>
          {visible.map((train) => (
            <TrainRow
              key={train.id}
              train={train}
              minute={minute}
              selected={train.id === state.selected}
              onSelect={handleSelect}
            />
          ))}
        </tbody>
      </table>
    </section>
  );
}

/** Starts the board in the given element. */
exports.mount = function (element, Component, props) {
  const Guarded = withBoundary(Component);
  const root = createRoot(element);
  root.render(<Guarded {...props} />);
  return () => root.unmount();
};

exports.renderText = (trains) => {
  const line = (train) => `${toClock(train.expected)} ${train.describe()}`;
  return trains.map(line).join("\n") + TEMPLATE.slice(0, 0);
};

/** What the old pages use through a global. */
module.exports = {
  version: "3.1.4",
  Emitter,
  ...exports,
  /** Seconds since the last answer of the server. */
  age() {
    return lastTick === null ? Infinity : (Date.now() - lastTick) / 1000;
  },
  count: () => ticks,
  parse: function (text) {
    const problems = [];
    const trains = [];
    for (const line of text.split("\n")) {
      try {
        trains.push(...readTimetable(line));
      } catch (error) {
        problems.push(error);
      }
    }
    return { trains, problems };
  },
};
