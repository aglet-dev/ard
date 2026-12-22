/**
 * Berth planner: assigns arriving ships to the quays of a small harbour.
 * This header is detached from the first statement by a blank line.
 */

import { EventEmitter } from "node:events";
import type { Readable } from "node:stream";

export type { Readable };

/** Metres, as measured on the waterline. */
export type Metres = number;

// A plain comment, so not part of the alias below.
export type Outcome<T, E = Error> =
  | { ok: true; value: T }
  | { ok: false; error: E };

/** Hours since the start of the plan. */

type Hour = number;

declare const BUILD_TAG: string;

/** Provided by the host page. */
declare function hostLog(level: "info" | "warn", text: string): void;
declare function hostLog(text: string): void;

declare namespace HostClock {
  function now(): number;

  /** Resolution in milliseconds. */
  const resolution: number;

  interface Zone {
    readonly id: string;
    offsetAt(time: number): number;
  }
}

const DEFAULT_MARGIN: Metres = 12; // free water between two hulls
export const PLAN_HORIZON: Hour = 72;

/* A block comment that is no doc comment. */
const GREETING = "Willkommen im Hafen – 港へようこそ {not a block}";

/** Both limits come from the harbour office. */
const MIN_DEPTH: Metres = 4,
  MAX_DEPTH: Metres = 21;

let planCounter = 0;

export const TIDE_TABLE = {
  low: 0.4,
  high: 3.9,
  names: ["Ebbe", "Flut"],
  nested: { step: 6.2 },
};

/**
 * Kind of cargo a ship carries.
 */
export enum Cargo {
  Container = "container",
  Bulk = "bulk",
  Tanker = "tanker", // needs a "}" quay
  Ferry = "ferry",
}

const enum Priority { Low, Normal, High }

/** Everything that has a stable identity. */
export interface Identified { readonly id: string }

export interface Ship extends Identified {
  name: string;
  length: Metres;
  draught: Metres;
  cargo: Cargo;
  arrival: Hour;
  stay: Hour;
  onBerthed?: (berth: string) => void;
}

/**
 * Storage for anything identified.
 *
 * @typeParam T the stored record
 */
export interface Repository<T extends Identified> {
  /** Number of records. */
  readonly size: number;

  /** Looks one record up. */
  find(id: string): T | undefined;
  find(predicate: (item: T) => boolean): T | undefined;

  // plain comment above a signature
  save(item: T): void;

  removeWhere<K extends keyof T>(
    key: K,
    value: T[K],
  ): number;
}

interface Closeable { close(): void }

/** Class decorator: remembers the class under a label. */
export function registered(label: string) {
  return function <C extends new (...args: any[]) => object>(
    target: C,
    context: ClassDecoratorContext<C>,
  ): void {
    registry.set(label, target);
    context.addInitializer(function () {
      hostLog(`registered ${label} { ${String(context.name)} }`);
    });
  };
}

const registry = new Map<string, new (...args: any[]) => object>();

/**
 * Method decorator that reports how long a call took.
 */
// The threshold is in milliseconds.
export function timed(threshold = 5) {
  return function <This, A extends unknown[], R>(
    method: (this: This, ...args: A) => R,
    context: ClassMethodDecoratorContext<This, (this: This, ...args: A) => R>,
  ) {
    function report(elapsed: number): void {
      if (elapsed > threshold) {
        hostLog("warn", `${String(context.name)} took ${elapsed} ms`);
      }
    }

    return function (this: This, ...args: A): R {
      const start = HostClock.now();
      try {
        return method.apply(this, args);
      } finally {
        report(HostClock.now() - start);
      }
    };
  };
}

/** Turns hours into a readable label. */
export function format(value: Hour): string;
/** Turns a ship into a readable label. */
export function format(value: Ship, verbose?: boolean): string;
// The implementation is hidden from callers.
export function format(value: Hour | Ship, verbose = false): string {
  if (typeof value === "number") {
    const day = Math.floor(value / 24);
    const hour = value % 24;
    return `day ${day}, ${hour.toString().padStart(2, "0")}:00`;
  }
  const base = `${value.name} (${value.cargo})`;
  return verbose ? `${base}, ${value.length} m × ${value.draught} m` : base;
}

export const ok = <T>(value: T): Outcome<T, never> => ({ ok: true, value });

/** The unhappy twin of `ok`. */
export const fail = <E>(error: E): Outcome<never, E> => ({
  ok: false,
  error,
});

const clamp = function (value: number, low: number, high: number): number {
  return Math.min(high, Math.max(low, value));
};

export function* hours(from: Hour, to: Hour): Generator<Hour, void, unknown> {
  for (let hour = from; hour < to; hour += 1) {
    yield hour;
  }
}

export class PlanError extends Error {
  static readonly CODE = "E_PLAN";

  constructor(
    message: string,
    readonly ship?: Ship,
  ) {
    super(message);
    this.name = "PlanError";
  }

  get code(): string { return PlanError.CODE; }
}

/**
 * A place where ships lie.
 */
export abstract class Berth implements Identified {
  /** Highest number of ships side by side. */
  protected static readonly MAX_RAFT = 2;

  private static readonly LABELS: Record<Cargo, string> = {
    [Cargo.Container]: "Containerkai",
    [Cargo.Bulk]: "Schüttgut",
    [Cargo.Tanker]: "Ölhafen",
    [Cargo.Ferry]: "Fähranleger",
  };

  static count = 0;

  protected readonly slots: Slot[] = [];
  private closed = false;

  constructor(
    readonly id: string,
    protected readonly length: Metres,
    protected readonly depth: Metres,
  ) {
    Berth.count += 1;
  }

  /** Whether this berth takes the cargo at all. */
  abstract accepts(cargo: Cargo): boolean;

  protected abstract surcharge(
    ship: Ship,
    hour: Hour,
  ): number;

  static label(cargo: Cargo): string {
    return Berth.LABELS[cargo];
  }

  get isClosed(): boolean {
    return this.closed;
  }

  /** Closing drops every slot that has not started. */
  set isClosed(value: boolean) {
    this.closed = value;
    if (value) {
      this.slots.length = 0;
    }
  }

  fits(ship: Ship): boolean {
    return (
      !this.closed &&
      this.accepts(ship.cargo) &&
      ship.length + DEFAULT_MARGIN <= this.length &&
      ship.draught < this.depth
    );
  }

  /**
   * Finds the first gap long enough for the ship.
   * Returns `undefined` when the horizon is reached.
   */
  @timed(2)
  firstGap(ship: Ship): Hour | undefined {
    const wanted = Math.max(0, ship.arrival);
    const overlaps = (start: Hour): Slot | undefined =>
      this.slots.find((slot) => {
        return start < slot.end && slot.start < start + ship.stay;
      });

    let candidate = wanted;
    while (candidate + ship.stay <= PLAN_HORIZON) {
      const blocking = overlaps(candidate);
      if (blocking === undefined) {
        return candidate;
      }
      // Jump behind the slot that is in the way: }
      candidate = blocking.end;
    }
    return undefined;
  }

  reserve(ship: Ship, start: Hour): Slot {
    const slot: Slot = {
      ship,
      berth: this.id,
      start,
      end: start + ship.stay,
      cost: ship.stay * 100 + this.surcharge(ship, start),
    };
    this.slots.push(slot);
    this.slots.sort((a, b) => a.start - b.start);
    ship.onBerthed?.(this.id);
    return slot;
  }
}

interface Slot {
  ship: Ship;
  berth: string;
  start: Hour;
  end: Hour;
  cost: number;
}

@registered("quay")
export class Quay extends Berth {
  private cranes = 2; // travelling cranes, {rail bound}
  accepts(cargo: Cargo): boolean {
    return cargo === Cargo.Container || cargo === Cargo.Bulk;
  }

  protected surcharge(ship: Ship, hour: Hour): number {
    const night = hour % 24 < 6;
    return (night ? 250 : 0) + this.cranes * ship.length;
  }

  /** Field with a function value, bound to the instance. */
  addCrane = (amount = 1): number => {
    this.cranes += amount;
    return this.cranes;
  };
}

/** Jetty for tankers. */
@registered(
  "jetty",
)
// Safety distance is checked elsewhere.
export class Jetty extends Berth {
  static readonly SAFETY_ZONE: Metres = 150;

  accepts(cargo: Cargo): boolean { return cargo === Cargo.Tanker; }
  protected surcharge(): number { return 900; }
}

// A class expression counts like a declaration.
const FerryRamp = class extends Berth {
  accepts(cargo: Cargo): boolean {
    return cargo === Cargo.Ferry;
  }

  protected surcharge(ship: Ship): number {
    return ship.stay > 2 ? 40 : 0;
  }
};

/** In-memory repository. */
export class MemoryRepository<T extends Identified>
  implements Repository<T>, Closeable
{
  private readonly items = new Map<string, T>();

  get size(): number {
    return this.items.size;
  }

  find(key: string | ((item: T) => boolean)): T | undefined {
    if (typeof key === "string") {
      return this.items.get(key);
    }
    for (const item of this.items.values()) {
      if (key(item)) return item;
    }
    return undefined;
  }

  save(item: T): void {
    this.items.set(item.id, item);
  }

  removeWhere<K extends keyof T>(key: K, value: T[K]): number {
    let removed = 0;
    for (const [id, item] of this.items) {
      if (item[key] === value) {
        this.items.delete(id);
        removed += 1;
      }
    }
    return removed;
  }

  close(): void {
    this.items.clear();
  }

  *all(): IterableIterator<T> {
    yield* this.items.values();
  }
}

/** Ways to order the waiting ships. */
export namespace Strategy {
  export type Compare = (a: Ship, b: Ship) => number;

  export const byArrival: Compare = (a, b) => a.arrival - b.arrival;

  /** Long ships first, they are hardest to place. */
  export function byLength(a: Ship, b: Ship): number {
    return b.length - a.length;
  }

  const weights = { length: 2, draught: 5 };

  export namespace Weighted {
    export interface Options {
      bias: number;
      tune(weight: number): number;
    }

    export function create(options: Options): Compare {
      const score = (ship: Ship): number => {
        const raw = ship.length * weights.length + ship.draught * weights.draught;
        return options.tune(raw) + options.bias;
      };
      return (a, b) => score(b) - score(a);
    }
  }

  export enum Name { Arrival, Length, Weighted }
}

export interface PlanReport {
  slots: Slot[];
  rejected: Array<{ ship: Ship; reason: string }>;
  total: number;
}

/**
 * Puts ships on berths, one after the other.
 */
@registered("planner")
export class Planner extends EventEmitter {
  private readonly berths: Berth[] = [];
  private readonly fleet = new MemoryRepository<Ship>();

  constructor(private readonly compare: Strategy.Compare = Strategy.byArrival) {
    super();
    planCounter += 1;
  }

  add(berth: Berth): this {
    this.berths.push(berth);
    return this;
  }

  announce(...ships: Ship[]): void {
    for (const ship of ships) {
      if (ship.draught > MAX_DEPTH || ship.draught <= 0) {
        throw new PlanError(`impossible draught: ${ship.draught}`, ship);
      }
      this.fleet.save(ship);
    }
  }

  /** Computes the whole plan. */

  @timed()
  run(): PlanReport {
    const report: PlanReport = { slots: [], rejected: [], total: 0 };
    const queue = [...this.fleet.all()].sort(this.compare);

    interface Candidate {
      berth: Berth;
      start: Hour;
    }

    /** Best berth for one ship, or a reason why there is none. */
    const choose = (ship: Ship): Outcome<Candidate, string> => {
      let best: Candidate | undefined;
      let anyFits = false;
      for (const berth of this.berths) {
        if (!berth.fits(ship)) {
          continue;
        }
        anyFits = true;
        const start = berth.firstGap(ship);
        if (start !== undefined && (!best || start < best.start)) {
          best = { berth, start };
        }
      }
      if (best) {
        return ok(best);
      }
      return fail(anyFits ? "no gap before the horizon" : "no berth fits");
    };

    for (const ship of queue) {
      const outcome = choose(ship);
      if (outcome.ok) {
        const { berth, start } = outcome.value;
        const slot = berth.reserve(ship, start);
        report.slots.push(slot);
        report.total += slot.cost;
        this.emit("berthed", slot);
      } else {
        report.rejected.push({ ship, reason: outcome.error });
        this.emit("rejected", ship);
      }
    }
    return report;
  }
}

/** Renders reports; every entry is a function of its own. */
export const renderers = {
  indent: "  ",

  /** One line per slot. */
  text(report: PlanReport): string {
    const lines = report.slots.map((slot) => {
      return `${this.indent}${format(slot.start)} ${slot.berth}: ${format(slot.ship)}`;
    });
    return [GREETING, ...lines].join("\n");
  },

  json: (report: PlanReport): string => JSON.stringify(report, null, 2),

  // Quotes are doubled, as usual for CSV.
  csv: function (report: PlanReport): string {
    const quote = (cell: string | number) => `"${String(cell).replace(/"/g, '""')}"`;
    return report.slots
      .map((slot) => [slot.berth, slot.ship.name, slot.start, slot.end].map(quote).join(","))
      .join("\n");
  },
};

const summaries = new WeakMap<PlanReport, string>(); /** cache for summarize */
export async function summarize(
  report: PlanReport,
  {
    renderer = "text",
    limit = 2_000,
  }: { renderer?: "text" | "json" | "csv"; limit?: number } = {},
): Promise<string> {
  const known = summaries.get(report);
  if (known !== undefined) {
    return known;
  }
  const body = renderers[renderer](report);
  const text = body.length > limit ? `${body.slice(0, limit)}…` : body;
  summaries.set(report, text);
  await Promise.resolve();
  return text;
}

export function parseShips(source: string): Ship[] {
  const pattern = /^(?<name>[^;{}]+);(?<length>\d+);(?<draught>\d+)$/u;
  const ships: Ship[] = [];

  function toShip(groups: Record<string, string>, line: number): Ship {
    return {
      id: `ship-${line}`,
      name: groups.name.trim(),
      length: clamp(Number(groups.length), 1, 400),
      draught: clamp(Number(groups.draught), 1, MAX_DEPTH),
      cargo: line % 2 === 0 ? Cargo.Container : Cargo.Tanker,
      arrival: line * 3,
      stay: 8,
    };
  }

  source.split("\n").forEach((text, index) => {
    const match = pattern.exec(text);
    if (match?.groups) {
      ships.push(toShip(match.groups, index));
    }
  });
  return ships;
}

const demoPlanner = new Planner(
  Strategy.Weighted.create({
    bias: Priority.High,
    tune: (weight) => Math.sqrt(weight),
  }),
);

demoPlanner
  .add(new Quay("Q1", 320, 14))
  .add(new Jetty("J1", 280, 18))
  .add(new FerryRamp("F1", 160, MIN_DEPTH + 3));

demoPlanner.on("rejected", (ship: Ship) => {
  function explain(): string {
    return `${ship.name} has to wait outside`;
  }
  hostLog("warn", explain());
});

/** Runs the demo plan with three invented ships. */
export default async function (tag: string = BUILD_TAG): Promise<string> {
  const source = [
    "Möwe;120;6",
    "Class { of } 1987;290;13",
    "Nordlicht;210;11",
  ].join("\n");

  demoPlanner.announce(...parseShips(source));
  const report = demoPlanner.run();
  const heading = () => `plan ${planCounter} (${tag})`;
  return `${heading()}\n${await summarize(report)}`;
}
