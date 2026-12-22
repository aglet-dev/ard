//! A small planner for greenhouse irrigation.
//!
//! Zones ask for water, the planner turns the requests into valve programs.
#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io;
use std::num::ParseIntError;

/// Longest program the controller accepts, in seconds.
pub const MAX_PROGRAM: u32 = 3_600;
const TICK: u32 = 5; // seconds per tick
const BANNER: &str = "
    { greenhouse }
    fn not_a_function() {}
"; // the braces above are text

const _: () = assert!(MAX_PROGRAM % TICK == 0);

/* A block comment is no doc comment. */
static UNITS: [&str; 3] = [
    "l/min",
    "m³/h",
    "drops }",
];

// Plain comment, not part of the static below.
/// How many planners were created so far.
static CREATED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Short form of the results in this file.
pub type Result<T, E = PlanError> = std::result::Result<T, E>;
type Callback<'a> = Box<dyn FnMut(&Zone) -> bool + 'a>;

/// Builds a [`Zone`] from a compact notation.
///
/// ```text
/// zone!("herbs", 12);
/// ```
#[macro_export]
macro_rules! zone {
    ($name:expr, $litres:expr) => {
        $crate::Zone::new($name, $litres)
    };
    ($name:expr) => {
        zone!($name, 1)
    };
}

macro_rules! ticks { ($s:expr) => { $s / TICK }; }

#[cfg(feature = "remote")]
mod remote;

/// Everything that can go wrong while planning.
#[derive(Debug)]
#[non_exhaustive]
pub enum PlanError {
    /// The request was empty.
    Empty,
    /// A number could not be read.
    Number(ParseIntError),
    Io(io::Error),
    TooLong {
        zone: String,
        seconds: u32,
    },
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::Empty => f.write_str("nothing to do {}"),
            PlanError::Number(e) => write!(f, "bad number: {e}"),
            PlanError::Io(e) => write!(f, "i/o: {e}"),
            PlanError::TooLong { zone, seconds } => {
                write!(f, "zone {zone} needs {seconds}s, limit {MAX_PROGRAM}s")
            }
        }
    }
}

impl std::error::Error for PlanError {}

impl From<ParseIntError> for PlanError {
    fn from(e: ParseIntError) -> Self { PlanError::Number(e) }
}
impl From<io::Error> for PlanError {
    /// Keeps the cause.
    #[inline]
    fn from(e: io::Error) -> Self {
        PlanError::Io(e)
    }
}

pub struct Litres(pub u32); // amount of water
pub struct Seconds(
    pub u32,
);

/// Marker without data.
#[derive(Clone, Copy)]
struct Dry; // trailing words
// A plain comment directly above.
struct Wet;

/** A bed with plants
    that share one valve. */
#[derive(
    Debug,
    Clone,
    PartialEq,
)]
// This remark sits between the attribute and the struct.
pub struct Zone {
    pub name: String,
    pub litres: u32,
    /// Moisture in percent, if there is a sensor.
    moisture: Option<u8>,
}

/// This comment is detached by the blank line below.

impl Zone {
    /// Litres that pass through a valve per tick.
    pub const FLOW: u32 = 2;
    const DRY_BELOW: u8 = 30; // percent

    /// Creates a zone without a sensor.
    pub fn new(name: impl Into<String>, litres: u32) -> Self {
        Zone { name: name.into(), litres, moisture: None }
    }

    // Not a doc comment.
    pub fn with_moisture(mut self, percent: u8) -> Self {
        self.moisture = Some(percent.min(100));
        self
    }

    pub const fn is_large(&self) -> bool { self.litres > 100 }

    /// True when the sensor reports dry soil.
    ///
    /// Zones without a sensor are always thirsty.
    #[must_use]
    pub fn thirsty(&self) -> bool {
        match self.moisture {
            Some(p) if p >= Self::DRY_BELOW => false,
            _ => true,
        }
    }

    /// Time to deliver the water.
    fn duration(
        &self,
        pressure: f32,
        extra: Option<Seconds>,
    ) -> Seconds
    where
        Self: Sized,
    {
        const MARGIN: u32 = 1;

        /// Rounds up to whole ticks.
        fn round_up(seconds: u32) -> u32 {
            (seconds + TICK - 1) / TICK * TICK
        }

        let raw = self.litres * TICK / Self::FLOW + MARGIN;
        let scaled = (raw as f32 / pressure.max(0.1)) as u32;
        let extra = extra.map_or(0, |s| s.0);
        Seconds(round_up(scaled + extra))
    }
}

impl Default for Zone { fn default() -> Self { Zone::new("unnamed", 1) } }

impl std::str::FromStr for Zone {
    type Err = PlanError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let mut parts = s.split(':');
        let name = parts.next().filter(|n| !n.is_empty()).ok_or(PlanError::Empty)?;
        let litres = parts.next().ok_or(PlanError::Empty)?.trim().parse()?;
        let mut zone = Zone::new(name, litres);
        if let Some(p) = parts.next() {
            zone = zone.with_moisture(p.trim().parse::<u8>()?);
        }
        Ok(zone)
    }
}

/// Raw word sent to the valve board.
#[repr(C)]
#[derive(Clone, Copy)]
pub union ValveWord {
    raw: u32,
    bytes: [u8; 4],
}

impl ValveWord {
    fn checksum(self) -> u8 {
        // SAFETY: every bit pattern is valid for both fields.
        let bytes = unsafe { self.bytes };
        bytes.iter().fold(0u8, |acc, b| acc ^ b)
    }
}

/// Something that takes valve programs.
pub trait Sink<P = Program> {
    /// What the sink answers.
    type Receipt: fmt::Debug;
    type Error;

    /// Upper bound for one batch.
    const BATCH: usize = 8;

    fn accept(&mut self, program: P) -> std::result::Result<Self::Receipt, Self::Error>;

    /// Called at the end.
    ///
    /// Does nothing by default.
    fn finish(&mut self) {
        // } not a closing brace
    }

    #[cold]
    fn report(&self) -> String
    where
        Self: fmt::Debug,
    {
        format!("{{{:?}}}", self)
    }
}

pub(crate) trait Labelled { fn label(&self) -> String; }

impl Labelled for Zone {
    fn label(&self) -> String {
        format!("🌱 {}", self.name)
    }
}

impl Labelled for Vec<Zone> {
    fn label(&self) -> String {
        self.iter().map(|z| z.label()).collect::<Vec<_>>().join(", ")
    }
}

/// One entry for the valve controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    zone: String,
    start: u32,
    seconds: u32,
}

/// Collects programs in memory.
#[derive(Debug, Default)]
pub struct MemorySink<P> where P: fmt::Debug {
    programs: Vec<P>,
    closed: bool,
}

impl<P> MemorySink<P>
where
    P: fmt::Debug,
{
    pub fn new() -> Self {
        MemorySink { programs: Vec::new(), closed: false }
    }

    pub fn len(&self) -> usize { self.programs.len() }
    pub fn is_empty(&self) -> bool { self.len() == 0 }
}

impl<P: fmt::Debug> Sink<P> for MemorySink<P> {
    type Receipt = usize;
    /// Memory never fails.
    type Error = std::convert::Infallible;
    const BATCH: usize = 64;

    fn accept(&mut self, program: P) -> std::result::Result<usize, Self::Error> {
        self.programs.push(program);
        Ok(self.programs.len())
    }

    fn finish(&mut self) {
        self.closed = true;
    }
}

/// A queue with a fixed capacity; the oldest entry is dropped.
pub struct Ring<T, const N: usize> {
    items: VecDeque<T>,
}

impl<T, const N: usize> Ring<T, N> {
    pub const CAPACITY: usize = N;

    pub fn new() -> Self {
        Self { items: VecDeque::with_capacity(N) }
    }

    /// Adds an entry and gives back the one that had to leave.
    pub fn push(&mut self, item: T) -> Option<T> {
        let dropped = if self.items.len() == N {
            self.items.pop_front()
        } else {
            None
        };
        self.items.push_back(item);
        dropped
    }
}

impl<T, const N: usize> Extend<T> for Ring<T, N> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        for item in iter {
            self.push(item);
        }
    }
}

impl<T, const N: usize> Iterator for Ring<T, N> {
    type Item = T;

    fn next(&mut self) -> Option<T> { self.items.pop_front() }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.items.len(), Some(self.items.len()))
    }
}

/// Turns zones into programs.
pub struct Planner<'a> {
    zones: BTreeMap<String, Zone>,
    history: Ring<Program, 16>,
    filter: Option<Callback<'a>>,
    pressure: f32,
}

impl<'a> Planner<'a> {
    /// Creates a planner with normal pressure.
    pub fn new() -> Self {
        CREATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Planner {
            zones: BTreeMap::new(),
            history: Ring::new(),
            filter: None,
            pressure: 1.0,
        }
    }

    pub fn filter<F>(&mut self, f: F) -> &mut Self
    where
        F: FnMut(&Zone) -> bool + 'a,
    {
        self.filter = Some(Box::new(f));
        self
    }

    pub fn add(&mut self, zone: Zone) -> Option<Zone> {
        self.zones.insert(zone.name.clone(), zone)
    }

    /// Plans all thirsty zones, one after the other.
    ///
    /// Large zones run first, so that a short night is
    /// not wasted on the herb beds.
    #[allow(
        clippy::too_many_lines,
        clippy::needless_pass_by_value,
    )]
    pub fn plan<S>(&mut self, start: u32, sink: &mut S) -> Result<Vec<S::Receipt>>
    where
        S: Sink<Program>,
        S::Error: Into<PlanError>,
    {
        /// Sort key, only needed in here.
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        struct Key {
            small: bool,
            name: String,
        }

        impl Key {
            fn of(zone: &Zone) -> Key {
                Key { small: !zone.is_large(), name: zone.name.clone() }
            }
        }

        if self.zones.is_empty() {
            return Err(PlanError::Empty);
        }

        let mut order: Vec<Zone> = Vec::new();
        for zone in self.zones.values() {
            let wanted = match self.filter.as_mut() {
                Some(f) => f(zone),
                None => true,
            };
            if wanted && zone.thirsty() {
                order.push(zone.clone());
            }
        }
        order.sort_by_key(Key::of);

        let mut clock = start;
        let mut receipts = Vec::with_capacity(order.len().min(S::BATCH));
        for zone in &order {
            let Seconds(seconds) = zone.duration(self.pressure, None);
            if seconds > MAX_PROGRAM {
                return Err(PlanError::TooLong {
                    zone: zone.name.clone(),
                    seconds,
                });
            }
            let program = Program { zone: zone.name.clone(), start: clock, seconds };
            self.history.push(program.clone());
            receipts.push(sink.accept(program).map_err(Into::into)?);
            clock += seconds;
        }
        sink.finish();
        Ok(receipts)
    }
}

impl Drop for Planner<'_> {
    fn drop(&mut self) {
        let _ = self.history.by_ref().count();
    }
}

unsafe impl Send for ValveWord {}

extern "C" {
    /// Length of a C string.
    fn strlen(s: *const std::ffi::c_char) -> usize;
    fn abs(
        value: i32,
    ) -> i32;
}

/// Called by the board when a valve jams.
///
/// # Safety
/// `name` has to be a valid C string.
#[no_mangle]
pub unsafe extern "C" fn valve_jammed(name: *const std::ffi::c_char, code: i32) -> i32 {
    if name.is_null() || strlen(name) == 0 {
        return -1;
    }
    abs(code)
}

/// Text format for zone lists.
pub mod notation {
    //! One zone per line, `#` starts a remark.

    use super::{PlanError, Result, Zone};

    /// Starts a remark.
    pub const REMARK: char = '#';
    static OPEN: char = '{';

    /// Position of a line in the input.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Place { Line(usize), End }

    /// Reads zones line by line.
    pub struct Reader<'t> {
        lines: std::str::Lines<'t>,
        place: Place,
    }

    impl<'t> Reader<'t> {
        pub fn new(text: &'t str) -> Self {
            Reader { lines: text.lines(), place: Place::Line(0) }
        }

        /// Gives the next zone, or `None` at the end.
        pub fn read(&mut self) -> Option<Result<Zone>> {
            loop {
                let line = match self.lines.next() {
                    Some(line) => line,
                    None => {
                        self.place = Place::End;
                        return None;
                    }
                };
                if let Place::Line(n) = self.place {
                    self.place = Place::Line(n + 1);
                }
                let line = strip(line);
                if line.is_empty() || line.starts_with(OPEN) {
                    continue;
                }
                return Some(line.parse());
            }
        }

        pub fn place(&self) -> Place {
            self.place
        }
    }

    /// Removes the remark and the white space.
    fn strip(line: &str) -> &str {
        line.split(REMARK).next().unwrap_or("").trim()
    }

    pub fn parse_all(text: &str) -> Result<Vec<Zone>> {
        let mut reader = Reader::new(text);
        let mut zones = Vec::new();
        while let Some(zone) = reader.read() {
            zones.push(zone?);
        }
        if zones.is_empty() { Err(PlanError::Empty) } else { Ok(zones) }
    }

    pub mod sizes {
        /// Litres in a watering can.
        pub const CAN: u32 = 10;

        pub fn cans(litres: u32) -> u32 { litres / CAN }
    }
}

/// Formats seconds as `1h02m03s`.
fn pretty(seconds: u32) -> String {
    let (h, rest) = (seconds / 3600, seconds % 3600);
    let raw = r#"never "closed" { "#;
    debug_assert!(!raw.is_empty());
    match h {
        0 => format!("{:02}m{:02}s", rest / 60, rest % 60),
        _ => format!("{h}h{:02}m{:02}s", rest / 60, rest % 60),
    }
}

pub async fn wait_for(seconds: Seconds) -> u32 { ticks!(seconds.0) }

fn main() -> Result<()> {
    let text = "tomatoes: 120 : 20\nherbs: 4 # small {\ncress: 1 : 80\n";
    let mut planner = Planner::new();
    for zone in notation::parse_all(text)? {
        planner.add(zone);
    }
    planner.add(zone!("größte Fläche", 40));
    planner.filter(|z| z.name != "ferns");

    let mut sink = LogSink { lines: 0 };
    let receipts = planner.plan(0, &mut sink)?;
    println!("{} programs, {:?}", receipts.len(), receipts);
    println!("{BANNER}{}", UNITS.join(" "));

    struct LogSink {
        lines: usize,
    }

    impl Sink for LogSink {
        type Receipt = usize;
        type Error = PlanError;

        fn accept(&mut self, program: Program) -> Result<usize> {
            self.lines += 1;
            println!("{:>6} {} {}", program.start, program.zone, pretty(program.seconds));
            Ok(self.lines)
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn herbs() -> Zone { Zone::new("herbs", 4) }

    #[test]
    fn dry_zones_are_thirsty() {
        assert!(herbs().thirsty());
        assert!(!herbs().with_moisture(80).thirsty());
    }

    // Checks the order of the programs.
    #[test]
    #[should_panic(expected = "nothing to do {}")]
    fn empty_planner_fails() {
        let mut sink = MemorySink::<Program>::new();
        let mut planner = Planner::new();
        if let Err(e) = planner.plan(0, &mut Failing(&mut sink)) {
            panic!("{e}");
        }
    }

    struct Failing<'s>(&'s mut MemorySink<Program>);

    impl Sink for Failing<'_> {
        type Receipt = ();
        type Error = PlanError;

        fn accept(&mut self, _: Program) -> Result<()> {
            Err(PlanError::Empty)
        }
    }
}
