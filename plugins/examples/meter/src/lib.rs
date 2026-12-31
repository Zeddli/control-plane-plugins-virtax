//! Adds up what each team uses, from the log itself.
//!
//! A machine belongs to the team its `team` label names, and uses memory and
//! processors while it is wanted running or paused, as with the `quota`
//! plugin. One that has no such label is nobody's, and is not added up.
//!
//! The plugin keeps a row for each team that runs something, with what that
//! comes to and since when, and a row for each day and team with what was
//! used. Whenever a change alters what a team runs, it adds "what ran, times
//! how long" to the day's row and notes what runs now. A period that goes
//! past midnight UTC is split between its days, of which the whole ones are
//! all alike and have one row together: a team that nobody touches for a year
//! costs no more to charge than one that was made yesterday.
//!
//! The time is the log's own, which is the same on every node, and the rows
//! are part of what the nodes agree on. So a leader that crashes loses no
//! period and has none counted twice, and every node answers with the same
//! sums.
//!
//! All of it is whole numbers: mebibytes times milliseconds, and processors
//! times milliseconds. A row holds five hundred years of a tebibyte.
//!
//! An operator may give a price for a gibibyte of memory and for a processor,
//! each for an hour, and is told then what each team's use comes to. The rows
//! have what was used and no money, so it is always reckoned at the prices
//! that are set when somebody asks.

#![no_std]

extern crate alloc;

use alloc::collections::BTreeMap;
use core::fmt;

use lockstep_plugin::Row;
use lockstep_plugin::prelude::*;

plugin! {
    name: "meter",
    about: "Adds up the memory and the processor time each team uses",
    hooks: { init, event },
    settings: {
        "label": "The label whose value names the team a machine belongs to: team when it is not set",
        "price.gib_hour": "What a GiB of memory costs for an hour, such as 0.005, in any currency",
        "price.cpu_hour": "What a processor costs for an hour, such as 0.04",
    },
    calls: {
        query usage: "What each team used, and what that costs: from and to are days such as 2026-12-30, team is one team, by=day tells each day by itself, exact=yes gives whole numbers",
        command forget: "Deletes the days before the one that before names, such as 2026-12-30",
    },
}

/// The rows of what runs: `now/<team>`.
const NOW: &str = "now/";
/// The rows of what was used: `used/<day>/<team>`. Of days that are alike it
/// is the first.
const USED: &str = "used/";
/// The row that says which label the others are counted by.
const COUNTED_BY: &str = "label";

/// What a team is kept under: its name, unless that is longer than the key of
/// a row has room for. Then it is the beginning of the name, and a number made
/// of all of it, which tells it from others that begin alike.
fn kept_as(team: String) -> String {
    // Of the 256 bytes the day takes up 16.
    const MOST: usize = 240;
    if team.len() <= MOST {
        return team;
    }
    let number = team
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |number, byte| {
            (number ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let mut end = MOST - 17;
    while !team.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}~{number:016x}", &team[..end])
}

/// The row of what `team` runs.
fn now_of(team: &str) -> String {
    [NOW, team].concat()
}

/// The milliseconds of an hour, and of a day.
const HOUR: u64 = 60 * 60 * 1_000;
const DAY: u64 = 24 * HOUR;

/// The days one `forget` deletes at most, times the teams: as many as its
/// fuel is sure to suffice for.
const FORGETS: usize = 2_500;

/// The days one `usage` tells of by themselves at most, times the teams: more
/// than an answer has room for.
const TELLS: usize = 2_000;

fn label(cluster: &Cluster) -> String {
    let label = cluster.setting("label");
    String::from(label.text().unwrap_or("team"))
}

/// Notes what runs. It is asked when the plugin is installed, and whenever
/// it is changed or turned on: when it was told of everything meanwhile there
/// is nothing to do, and when not, it charges for as long as it knew what
/// ran, and begins anew.
fn init(init: &Init, cluster: &Cluster) -> Verdict {
    for Label { key, value } in &init.settings {
        match key.as_str() {
            "label" if value.is_empty() => return refuse!("label names no label"),
            Prices::MEMORY | Prices::CPUS if price_of(value).is_none() => {
                return refuse!("{key} must be a price such as 0.005, not {value:?}");
            }
            "label" | Prices::MEMORY | Prices::CPUS => {}
            _ => {
                return refuse!(
                    "there is no setting {key}: there are label, {} and {}",
                    Prices::MEMORY,
                    Prices::CPUS
                );
            }
        }
    }
    let label = label(cluster);
    let whole = init.off_since.is_none() && init.missed_since.is_none();
    if whole && cluster.row(COUNTED_BY).as_deref() == Some(label.as_bytes()) {
        return Verdict::Allow;
    }
    let totals = cluster.totals(&label);
    let now: Vec<(String, Runs)> = totals
        .map(|total| {
            let runs = Runs::of(total.total(), init.at);
            (kept_as(total.value), runs)
        })
        .collect();
    for (team, runs) in running(cluster) {
        runs.charge(&team, known_until(runs.since, init), cluster);
        // They are in the order of their names, but for some that are too
        // long: one that is not found is written again below.
        if now.binary_search_by(|(now, _)| now.cmp(&team)).is_err() {
            cluster.delete(now_of(&team));
        }
    }
    for (team, runs) in &now {
        runs.note(team, cluster);
    }
    put(cluster, COUNTED_BY, label.as_bytes());
    Verdict::Allow
}

/// Until when it is known what a team ran that was noted at `since`.
fn known_until(since: u64, init: &Init) -> u64 {
    // What was noted after the first change that was missed was right again.
    let missed = init.missed_since.filter(|missed| *missed >= since);
    let until = init.off_since.into_iter().chain(missed).min();
    until.unwrap_or(init.at).min(init.at)
}

fn event(events: &Events, cluster: &Cluster) {
    let label = label(cluster);
    let altered = events.machines.iter();
    let mut teams: Vec<&str> = altered
        .flat_map(|altered| altered.recounted(&label))
        .collect();
    teams.sort_unstable();
    teams.dedup();
    for team in teams {
        let kept = kept_as(String::from(team));
        if let Some(ran) = cluster.row(now_of(&kept)) {
            Runs::read(&ran).charge(&kept, events.at, cluster);
        }
        Runs::of(cluster.total(&label, team), events.at).note(&kept, cluster);
    }
}

fn usage(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
    let mut told = Told {
        asked: Asked::of(call)?,
        used: BTreeMap::new(),
    };
    let mut read = Reader::default();
    for row in cluster.rows(USED) {
        if let Some((days, team)) = read.row(&row) {
            told.add(team, &days)?;
        }
    }
    // What runs since the last change is on no day's row yet.
    for (team, runs) in running(cluster) {
        runs.by_day(call.at)
            .try_for_each(|days| told.add(&team, &days))?;
    }
    let Told { asked, used } = told;
    let [of_memory, of_cpus] = match asked.exact {
        true => ["mib_ms", "cpu_ms"],
        false => ["gib_hours", "cpu_hours"],
    };
    let prices = Prices::set(cluster).filter(|_| !asked.exact);
    let mut answer = Answer::new();
    for (of, used) in &used {
        let (day, team) = match asked.by_day {
            true => of.split_once('/').unwrap_or_default(),
            false => ("", of.as_str()),
        };
        let (memory, cpus) = match asked.exact {
            true => (used.memory.to_string(), used.cpus.to_string()),
            false => (
                Hours::of(used.memory, 1_024).to_string(),
                Hours::of(used.cpus, 1).to_string(),
            ),
        };
        let cost = prices.as_ref().map(|prices| prices.of(used));
        let mut row = Vec::with_capacity(5);
        if asked.by_day {
            row.push(("day", day));
        }
        row.extend([("team", team), (of_memory, &memory), (of_cpus, &cpus)]);
        if let Some(cost) = &cost {
            row.push(("cost", cost));
        }
        answer.row(&row);
    }
    Ok(answer)
}

/// What somebody wants to know of.
#[derive(Default)]
struct Asked {
    from: Option<u64>,
    to: Option<u64>,
    team: Option<String>,
    by_day: bool,
    exact: bool,
}

impl Asked {
    fn of(call: &Call) -> Result<Self, String> {
        let mut asked = Self::default();
        for argument in &call.args {
            let value = argument.value.as_str();
            match argument.name.as_str() {
                "from" => asked.from = Some(day_of(value)?),
                "to" => asked.to = Some(day_of(value)?),
                "team" => asked.team = Some(kept_as(String::from(value))),
                "by" if value == "day" => asked.by_day = true,
                "by" => return Err(format!("it tells by day, and not by {value:?}")),
                "exact" => asked.exact = value == "yes",
                other => {
                    return Err(format!(
                        "there is no argument {other}: it takes from, to, team, by and exact"
                    ));
                }
            }
        }
        Ok(asked)
    }

    /// Those of these days that it is about: the first, and the one after the
    /// last. When it is about none, that is not after the first.
    fn days(&self, days: &Days) -> (u64, u64) {
        let from = self.from.map_or(days.first, |from| from.max(days.first));
        let end = days.first + days.many;
        (from, self.to.map_or(end, |to| end.min(to + 1)))
    }
}

/// What was found of what somebody wants to know.
struct Told {
    asked: Asked,
    /// What was used by each team, or on each day by each team: `<day>/<team>`.
    used: BTreeMap<String, Used>,
}

impl Told {
    /// Adds what `team` used on `days`, as far as somebody asked for it.
    fn add(&mut self, team: &str, days: &Days) -> Result<(), String> {
        let asked = &self.asked;
        if asked.team.as_deref().is_some_and(|asked| asked != team) {
            return Ok(());
        }
        let (from, end) = asked.days(days);
        if from < end && !asked.by_day {
            let used = self.used.entry(String::from(team)).or_default();
            used.add(&days.used.times(end - from));
            return Ok(());
        }
        for day in from..end {
            if self.used.len() > TELLS {
                return Err(String::from(
                    "these are more days than an answer has room for: ask for fewer, or for one team",
                ));
            }
            let of = [&Date(day).text(), "/", team].concat();
            self.used.entry(of).or_default().add(&days.used);
        }
        Ok(())
    }
}

/// What a gibibyte of memory and a processor cost for an hour, in billionths
/// of whatever the operator reckons in.
struct Prices {
    memory: u64,
    cpus: u64,
}

impl Prices {
    /// The settings that have them.
    const MEMORY: &str = "price.gib_hour";
    const CPUS: &str = "price.cpu_hour";

    /// Those that are set, and nought for the one that is not: none when
    /// neither is.
    fn set(cluster: &Cluster) -> Option<Self> {
        let price = |of: &str| cluster.setting(of).text().and_then(price_of);
        match (price(Self::MEMORY), price(Self::CPUS)) {
            (None, None) => None,
            (memory, cpus) => Some(Self {
                memory: memory.unwrap_or(0),
                cpus: cpus.unwrap_or(0),
            }),
        }
    }

    /// What `used` comes to, to four decimals.
    fn of(&self, used: &Used) -> String {
        let cost = |used: u64, price: u64| u128::from(used).saturating_mul(u128::from(price));
        // The memory is in mebibytes, and all of it in milliseconds.
        let memory = cost(used.memory, self.memory);
        let cpus = cost(used.cpus, self.cpus).saturating_mul(1_024);
        let unit = 1_024 * u128::from(HOUR) * 100_000;
        let sum = memory.saturating_add(cpus).saturating_add(unit / 2) / unit;
        let sum = u64::try_from(sum).unwrap_or(u64::MAX);
        format!("{}.{:04}", sum / 10_000, sum % 10_000)
    }
}

/// The price that `text` says, in billionths: it has nine decimals at most,
/// and no more letters than its digits and its point.
fn price_of(text: &str) -> Option<u64> {
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    let digits = |text: &str| text.bytes().all(|letter| letter.is_ascii_digit());
    if !digits(whole) || !digits(part) || part.len() > 9 {
        return None;
    }
    let billionths = part.parse::<u64>().ok()? * 10_u64.pow(9 - part.len() as u32);
    let whole = whole.parse::<u64>().ok()?;
    whole.checked_mul(1_000_000_000)?.checked_add(billionths)
}

fn forget(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
    let before = match &call.args[..] {
        [argument] if argument.name == "before" => day_of(&argument.value)?,
        _ => return Err(String::from("it takes one argument, before=<day>")),
    };
    let mut deleted = 0;
    let mut more = false;
    let mut read = Reader::default();
    // The days are in their order, and the oldest come first.
    for row in cluster.rows(USED) {
        let Some((days, team)) = read.row(&row).filter(|(days, _)| days.first < before) else {
            break;
        };
        if deleted == FORGETS {
            more = true;
            break;
        }
        cluster.delete(&row.key);
        deleted += 1;
        // Of days that are alike the later ones stay.
        let end = days.first + days.many;
        if end > before {
            let left = Days {
                first: before,
                many: end - before,
                ..days
            };
            left.note(team, cluster);
        }
    }
    let mut answer = Answer::new();
    answer.row(&[
        ("deleted", &deleted.to_string()),
        ("more", if more { "yes" } else { "no" }),
    ]);
    Ok(answer)
}

/// What a team runs, and since when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Runs {
    /// In mebibytes.
    memory: u64,
    cpus: u64,
    /// In milliseconds since 1970.
    since: u64,
}

impl Runs {
    fn of(total: Total, since: u64) -> Self {
        Self {
            memory: total.memory >> 20,
            cpus: total.cpus,
            since,
        }
    }

    fn read(row: &[u8]) -> Self {
        let [memory, cpus, since] = numbers(row);
        Self {
            memory,
            cpus,
            since,
        }
    }

    /// Notes that this is what `team` runs, or that it runs nothing.
    fn note(&self, team: &str, cluster: &Cluster) {
        let row = now_of(team);
        if (self.memory, self.cpus) == (0, 0) {
            cluster.delete(row);
        } else {
            let numbers = [self.memory, self.cpus, self.since];
            put(cluster, &row, bytes(numbers).as_flattened());
        }
    }

    /// Adds what `team` used until `until` to its days.
    fn charge(&self, team: &str, until: u64, cluster: &Cluster) {
        self.by_day(until).for_each(|days| days.note(team, cluster));
    }

    /// What this comes to until `until`: on the day it began, on the whole
    /// days after that, and on the day it ended.
    fn by_day(self, until: u64) -> impl Iterator<Item = Days> {
        let mut from = self.since;
        core::iter::from_fn(move || {
            // A change that came without a time gives nothing to go by.
            if from >= until || from == 0 {
                return None;
            }
            let first = from / DAY;
            let whole = match from % DAY {
                0 => until / DAY - first,
                _ => 0,
            };
            let (many, ran) = match whole {
                0 => (1, until.min((first + 1) * DAY) - from),
                _ => (whole, DAY),
            };
            from += many * ran;
            let runs = Used {
                memory: self.memory,
                cpus: self.cpus,
            };
            Some(Days {
                first,
                many,
                used: runs.times(ran),
            })
        })
    }
}

/// So many days on which a team used the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Days {
    first: u64,
    many: u64,
    /// On each of them.
    used: Used,
}

/// Reads the rows of what was used, one after the other. All those of a day
/// follow each other, and which day that is, is worked out once for them.
#[derive(Default)]
struct Reader {
    text: String,
    day: u64,
}

impl Reader {
    /// The days a row is of, and whose they are.
    fn row<'a>(&mut self, row: &'a Row) -> Option<(Days, &'a str)> {
        let (day, team) = text(&row.key).strip_prefix(USED)?.split_once('/')?;
        if self.text != day {
            self.day = day_of(day).ok()?;
            self.text = String::from(day);
        }
        let [memory, cpus, many] = numbers(&row.value);
        let days = Days {
            first: self.day,
            many: many.max(1),
            used: Used { memory, cpus },
        };
        Some((days, team))
    }
}

impl Days {
    /// Writes down that `team` used this, on one day beside what else it did
    /// on that day. Of a whole day there is nothing else.
    fn note(&self, team: &str, cluster: &Cluster) {
        let row = [USED, &Date(self.first).text(), "/", team].concat();
        let mut used = self.used;
        if self.many > 1 {
            let numbers = [used.memory, used.cpus, self.many];
            return put(cluster, &row, bytes(numbers).as_flattened());
        }
        if let Some(noted) = cluster.row(&row) {
            let [memory, cpus] = numbers(&noted);
            used.add(&Used { memory, cpus });
        }
        put(
            cluster,
            &row,
            bytes([used.memory, used.cpus]).as_flattened(),
        );
    }
}

/// Every team that runs something, with what that is.
fn running(cluster: &Cluster) -> Vec<(String, Runs)> {
    let rows = cluster.rows(NOW);
    rows.map(|row| {
        (
            String::from(&text(&row.key)[NOW.len()..]),
            Runs::read(&row.value),
        )
    })
    .collect()
}

/// What was used: mebibytes times milliseconds, and processors times
/// milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Used {
    memory: u64,
    cpus: u64,
}

impl Used {
    fn times(self, times: u64) -> Self {
        Self {
            memory: self.memory.saturating_mul(times),
            cpus: self.cpus.saturating_mul(times),
        }
    }

    fn add(&mut self, more: &Self) {
        self.memory = self.memory.saturating_add(more.memory);
        self.cpus = self.cpus.saturating_add(more.cpus);
    }
}

/// Writes a row. Without it the sums would be wrong and nobody would know: so
/// the plugin stops, and virtax counts that it missed a change.
fn put(cluster: &Cluster, row: &str, value: &[u8]) {
    if let Err(why) = cluster.put(row, value) {
        cluster.log(Level::Warn, &format!("{row} is not kept: {why}"));
        panic!("a row is missing");
    }
}

/// The numbers a row holds: nought for each it lacks.
fn numbers<const MANY: usize>(row: &[u8]) -> [u64; MANY] {
    let mut numbers = [0; MANY];
    let (each, _) = row.as_chunks();
    for (number, bytes) in numbers.iter_mut().zip(each) {
        *number = u64::from_le_bytes(*bytes);
    }
    numbers
}

fn bytes<const MANY: usize>(numbers: [u64; MANY]) -> [[u8; 8]; MANY] {
    numbers.map(u64::to_le_bytes)
}

/// The key of a row: this plugin writes none that is no text.
fn text(key: &[u8]) -> &str {
    core::str::from_utf8(key).unwrap_or_default()
}

/// A number of hours to three decimals.
struct Hours(u64);

impl Hours {
    /// The hours in so many milliseconds times a unit that `units` make one
    /// of.
    fn of(milliseconds: u64, units: u64) -> Self {
        let thousandth = HOUR / 1_000 * units;
        Self(milliseconds.saturating_add(thousandth / 2) / thousandth)
    }
}

impl fmt::Display for Hours {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:03}", self.0 / 1_000, self.0 % 1_000)
    }
}

/// A day, as the number of days since the first of 1970, written as
/// `2026-12-30`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Date(u64);

impl Date {
    /// By way of years that begin in March, so that a leap day is a year's
    /// last, in eras of 400 years, which are all alike.
    fn text(self) -> String {
        let days = self.0 + 719_468;
        let (era, day) = (days / 146_097, days % 146_097);
        let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        let month = (5 * day + 2) / 153;
        let day = day - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        let year = year + era * 400 + u64::from(month <= 2);
        let mut text = String::with_capacity(10);
        for (number, digits) in [(year, 4), (month, 2), (day, 2)] {
            if !text.is_empty() {
                text.push('-');
            }
            write(number, digits, &mut text);
        }
        text
    }
}

/// Writes `number` with at least so many digits. `write!` takes ten times as
/// much fuel, and here it is for every team and day.
fn write(number: u64, digits: usize, text: &mut String) {
    let mut written = [b'0'; 20];
    let mut left = number;
    let mut from = written.len();
    while left > 0 {
        from -= 1;
        written[from] = b"0123456789"[(left % 10) as usize];
        left /= 10;
    }
    let from = from.min(written.len() - digits);
    text.extend(written[from..].iter().copied().map(char::from));
}

/// The day that `text` names.
fn day_of(text: &str) -> Result<u64, String> {
    let read = || {
        let mut parts = text.splitn(3, '-').map(|part| part.parse::<u64>().ok());
        let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
        if !(1970..10_000).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day)
        {
            return None;
        }
        let year = year - u64::from(month <= 2);
        let month = if month > 2 { month - 3 } else { month + 9 };
        let of_era = year % 400;
        let of_year = (153 * month + 2) / 5 + day - 1;
        let days = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
        let day = (year / 400 * 146_097 + days).checked_sub(719_468)?;
        // The 30th of February is no day, nor is one written another way.
        (Date(day).text() == text).then_some(day)
    };
    read().ok_or_else(|| format!("{text:?} is no day such as 2026-12-30"))
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use lockstep_plugin::prelude::*;
    use lockstep_plugin::trial::{Trial, running};

    use super::{DAY, Date, HOUR, Prices, Used, day_of, price_of};

    const GIB: u64 = 1 << 30;

    fn machine(id: &str, team: &str, cpus: u32, gib: u64) -> Machine {
        Machine {
            cpus,
            memory: gib * GIB,
            ..running(id, &[("team", team)])
        }
    }

    fn resting(machine: Machine) -> Machine {
        Machine {
            wanted: Phase::Hibernated.into(),
            ..machine
        }
    }

    /// Midnight, the 30th of December 2026.
    fn midnight() -> u64 {
        day_of("2026-12-30").expect("a day") * DAY
    }

    /// The table as text: a line for each row.
    fn usage(trial: &mut Trial<'_>, args: &[(&str, &str)]) -> Vec<String> {
        let answer = trial.query(super::usage, args).expect("an answer");
        let (of, exact) = match args.contains(&("exact", "yes")) {
            true => (["mib_ms", "cpu_ms"], " exact"),
            false => (["gib_hours", "cpu_hours"], ""),
        };
        answer
            .values("team")
            .zip(answer.values(of[0]).zip(answer.values(of[1])))
            .map(|(team, (memory, cpus))| format!("{team} {memory} {cpus}{exact}"))
            .collect()
    }

    #[test]
    fn a_team_uses_what_it_runs_for_as_long_as_it_does() {
        let mut trial = Trial::new().at(midnight());
        assert_eq!(trial.init(super::init), Verdict::Allow);
        assert!(usage(&mut trial, &[]).is_empty());
        trial.event(super::event, machine("a", "blue", 2, 4));
        trial.passes(HOUR);
        // What runs still is added up to when somebody asks.
        assert_eq!(usage(&mut trial, &[]), ["blue 4.000 2.000"]);
        trial.event(super::event, machine("b", "red", 1, 1));
        trial.event(super::event, machine("a", "blue", 2, 8));
        trial.passes(HOUR / 2);
        assert_eq!(
            usage(&mut trial, &[]),
            ["blue 8.000 3.000", "red 0.500 0.500"]
        );
        trial.event(super::event, resting(machine("a", "blue", 2, 8)));
        trial.event_removal(super::event, "b");
        trial.passes(10 * HOUR);
        assert_eq!(
            usage(&mut trial, &[]),
            ["blue 8.000 3.000", "red 0.500 0.500"]
        );
        assert_eq!(usage(&mut trial, &[("team", "red")]), ["red 0.500 0.500"]);
        let exact = [("team", "red"), ("exact", "yes")];
        let (memory, cpus) = (1024 * HOUR / 2, HOUR / 2);
        assert_eq!(
            usage(&mut trial, &exact),
            [format!("red {memory} {cpus} exact")]
        );
        assert_eq!(trial.cluster().rows("now/").count(), 0, "nothing runs");
    }

    /// The same events with a machine renamed in between: what alters
    /// nothing a team uses writes nothing.
    #[test]
    fn what_a_team_does_not_use_more_or_less_by_is_no_matter() {
        let mut trial = Trial::new().at(midnight());
        let _ = trial.init(super::init);
        trial.event(super::event, machine("a", "blue", 1, 1));
        trial.passes(HOUR);
        let renamed = Machine {
            name: "other".to_owned(),
            ..machine("a", "blue", 1, 1)
        };
        trial.event(super::event, renamed);
        trial.event(super::event, resting(machine("c", "blue", 9, 9)));
        assert_eq!(trial.cluster().rows("used/").count(), 0);
        // One that belongs to nobody is not added up.
        trial.event(super::event, running("d", &[]));
        trial.passes(HOUR);
        assert_eq!(usage(&mut trial, &[]), ["blue 2.000 2.000"]);
    }

    #[test]
    fn a_price_says_what_each_team_comes_to() {
        let mut trial = Trial::new().at(midnight());
        let _ = trial.init(super::init);
        trial.event(super::event, machine("a", "blue", 2, 4));
        trial.event(super::event, machine("b", "red", 1, 1));
        trial.passes(10 * HOUR);
        let cost = |trial: &mut Trial<'_>, args: &[(&str, &str)]| -> Vec<String> {
            let answer = trial.query(super::usage, args).expect("an answer");
            answer.values("cost").map(String::from).collect()
        };
        assert_eq!(cost(&mut trial, &[]), ["", ""], "nobody set a price");
        let mut trial = trial.setting("price.gib_hour", "0.005");
        assert_eq!(cost(&mut trial, &[]), ["0.2000", "0.0500"], "memory alone");
        // 40 GiB hours and 20 processor hours, and 10 of each.
        let mut trial = trial.setting("price.cpu_hour", "0.04");
        assert_eq!(cost(&mut trial, &[]), ["1.0000", "0.4500"]);
        assert_eq!(cost(&mut trial, &[("team", "red")]), ["0.4500"]);
        let exact = [("team", "red"), ("exact", "yes")];
        assert_eq!(cost(&mut trial, &exact), [""], "whole numbers are not sums");
        // A year of it, at a price with as many decimals as one may have.
        trial.passes(365 * DAY - 10 * HOUR);
        let mut trial = trial
            .setting("price.gib_hour", "0.123456789")
            .setting("price.cpu_hour", "1000000");
        let red = [("team", "red")];
        assert_eq!(cost(&mut trial, &red), ["8760001081.4815"]);
    }

    #[test]
    fn a_cost_is_rounded_to_its_fourth_decimal() {
        let prices = |memory: &str, cpus: &str| Prices {
            memory: price_of(memory).expect("a price"),
            cpus: price_of(cpus).expect("a price"),
        };
        let hour = |mebibytes: u64, cpus: u64| Used {
            memory: mebibytes * HOUR,
            cpus: cpus * HOUR,
        };
        assert_eq!(prices("0", "0").of(&hour(1_024, 1)), "0.0000");
        assert_eq!(prices("0.00005", "0").of(&hour(1_024, 1)), "0.0001");
        assert_eq!(prices("0.000049999", "0").of(&hour(1_024, 1)), "0.0000");
        assert_eq!(prices("0.5", "0").of(&hour(1, 0)), "0.0005");
        assert_eq!(prices("1", "2.5").of(&hour(512, 3)), "8.0000");
        // Whatever a price is and whatever was used, it is a number.
        let most = Used {
            memory: u64::MAX,
            cpus: u64::MAX,
        };
        let price = "18446744073.709551615";
        assert_eq!(price_of(price), Some(u64::MAX));
        assert_eq!(prices(price, price).of(&most), "1844674407370955.1615");
    }

    #[test]
    fn a_price_has_nine_decimals_at_most() {
        for (text, billionths) in [
            ("0", 0),
            ("5", 5_000_000_000),
            ("0.005", 5_000_000),
            ("0.04", 40_000_000),
            ("12.000000001", 12_000_000_001),
            ("007.10", 7_100_000_000),
        ] {
            assert_eq!(price_of(text), Some(billionths), "{text}");
        }
        for wrong in [
            "",
            ".",
            ".5",
            "5.",
            "-1",
            "+1",
            "1,5",
            "1e3",
            "$5",
            " 5",
            "0.0000000001",
            "18446744073.709551616",
            "99999999999",
            "1.2.3",
        ] {
            assert_eq!(price_of(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn each_day_is_told_by_itself_when_somebody_asks_for_that() {
        let mut trial = Trial::new()
            .at(midnight() + 6 * HOUR)
            .setting("price.cpu_hour", "0.5");
        let _ = trial.init(super::init);
        trial.event(super::event, machine("a", "blue", 1, 2));
        trial.passes(12 * HOUR);
        trial.event(super::event, machine("b", "red", 2, 1));
        trial.passes(3 * DAY);
        trial.event_removal(super::event, "b");
        trial.passes(HOUR);
        let days = |trial: &mut Trial<'_>, args: &[(&str, &str)]| -> Vec<String> {
            let args = [&[("by", "day")], args].concat();
            let answer = trial.query(super::usage, &args).expect("an answer");
            let columns = ["day", "team", "gib_hours", "cpu_hours", "cost"];
            let columns = columns.map(|of| answer.values(of).collect::<Vec<_>>());
            (0..columns[0].len())
                .map(|row| columns.each_ref().map(|column| column[row]).join(" "))
                .collect()
        };
        let all = [
            "2026-12-30 blue 36.000 18.000 9.0000",
            "2026-12-30 red 6.000 12.000 6.0000",
            "2026-12-31 blue 48.000 24.000 12.0000",
            "2026-12-31 red 24.000 48.000 24.0000",
            "2027-01-01 blue 48.000 24.000 12.0000",
            "2027-01-01 red 24.000 48.000 24.0000",
            "2027-01-02 blue 38.000 19.000 9.5000",
            "2027-01-02 red 18.000 36.000 18.0000",
        ];
        assert_eq!(days(&mut trial, &[]), all);
        let some = [("from", "2026-12-31"), ("to", "2027-01-01")];
        assert_eq!(days(&mut trial, &some), all[2..6]);
        let red = [("team", "red"), ("to", "2026-12-30")];
        assert_eq!(days(&mut trial, &red), all[1..2]);
        // Six years of days are more than an answer holds, a month is not.
        trial.passes(6 * 365 * DAY);
        let blue = [("by", "day"), ("team", "blue")];
        let refused = trial.query(super::usage, &blue).expect_err("too many");
        assert_eq!(
            refused,
            "these are more days than an answer has room for: ask for fewer, or for one team"
        );
        let march = [
            ("team", "blue"),
            ("from", "2028-03-01"),
            ("to", "2028-03-31"),
        ];
        assert_eq!(days(&mut trial, &march).len(), 31);
    }

    #[test]
    fn a_machine_that_changes_teams_is_the_other_s_from_then_on() {
        let mut trial = Trial::new().at(midnight());
        let _ = trial.init(super::init);
        trial.event(super::event, machine("a", "blue", 1, 2));
        trial.passes(HOUR);
        trial.event(super::event, machine("a", "red", 1, 2));
        trial.passes(2 * HOUR);
        assert_eq!(
            usage(&mut trial, &[]),
            ["blue 2.000 1.000", "red 4.000 2.000"]
        );
    }

    #[test]
    fn a_period_that_goes_past_midnight_is_split_between_its_days() {
        let mut trial = Trial::new().at(midnight() - HOUR);
        let _ = trial.init(super::init);
        trial.event(super::event, machine("a", "blue", 1, 1));
        trial.passes(2 * DAY + 3 * HOUR);
        let all = |trial: &mut Trial<'_>| {
            [
                usage(trial, &[]),
                usage(trial, &[("to", "2026-12-29")]),
                usage(trial, &[("from", "2026-12-30"), ("to", "2026-12-30")]),
                usage(trial, &[("from", "2026-12-30"), ("to", "2026-12-31")]),
                usage(trial, &[("from", "2027-01-01")]),
                usage(trial, &[("from", "2027-01-02")]),
            ]
        };
        let expected = [
            vec!["blue 51.000 51.000".to_owned()],
            vec!["blue 1.000 1.000".to_owned()],
            vec!["blue 24.000 24.000".to_owned()],
            vec!["blue 48.000 48.000".to_owned()],
            vec!["blue 2.000 2.000".to_owned()],
            vec![],
        ];
        assert_eq!(all(&mut trial), expected, "while it runs");
        trial.event_removal(super::event, "a");
        assert_eq!(trial.cluster().rows("used/").count(), 3);
        assert_eq!(all(&mut trial), expected, "when it is over");
    }

    /// Whole days that are alike have one row, whatever is asked of them and
    /// forgotten: what is left is what a row for each would leave.
    #[test]
    fn a_team_that_nobody_touches_has_a_row_for_all_its_whole_days() {
        let mut trial = Trial::new().at(midnight() + 6 * HOUR);
        let _ = trial.init(super::init);
        trial.event(super::event, machine("a", "blue", 2, 1));
        // To the end of the 10th of January 2028, but for an hour.
        trial.passes(376 * DAY + 17 * HOUR);
        let used = |trial: &mut Trial<'_>, from: &str, to: &str| {
            usage(trial, &[("from", from), ("to", to)])
        };
        let hours = |hours: u64| vec![format!("blue {hours}.000 {}.000", 2 * hours)];
        for over in [false, true] {
            if over {
                trial.event(super::event, resting(machine("a", "blue", 2, 1)));
                assert_eq!(trial.cluster().rows("").count(), 4, "the label's too");
            }
            for (from, to, ran) in [
                ("2026-12-01", "2026-12-30", 18),
                ("2026-12-30", "2026-12-31", 18 + 24),
                ("2027-02-01", "2027-02-28", 28 * 24),
                ("2027-01-01", "2027-12-31", 365 * 24),
                ("2028-01-09", "2028-01-10", 24 + 23),
                ("2026-12-30", "2028-01-10", 376 * 24 + 17),
            ] {
                assert_eq!(used(&mut trial, from, to), hours(ran), "{from} to {to}");
            }
            assert!(used(&mut trial, "2028-01-11", "2028-02-01").is_empty());
        }
        let forget = |trial: &mut Trial<'_>, before: &str| {
            let answer = trial.command(super::forget, &[("before", before)]);
            let answer = answer.expect("it does");
            let deleted: Vec<String> = answer.values("deleted").map(String::from).collect();
            (deleted[0].clone(), trial.cluster().rows("used/").count())
        };
        assert_eq!(forget(&mut trial, "2026-12-30"), (String::from("0"), 3));
        // The day it began goes, and of the year after it all but a day.
        assert_eq!(forget(&mut trial, "2028-01-09"), (String::from("2"), 2));
        assert_eq!(usage(&mut trial, &[]), hours(24 + 23));
        assert_eq!(forget(&mut trial, "2028-01-10"), (String::from("1"), 1));
        assert_eq!(usage(&mut trial, &[]), hours(23));
        assert_eq!(forget(&mut trial, "2028-01-11"), (String::from("1"), 0));
        assert!(usage(&mut trial, &[]).is_empty());
    }

    #[test]
    fn what_ran_before_the_plugin_came_counts_from_when_it_came() {
        let mut trial = Trial::new()
            .at(midnight())
            .with(machine("a", "blue", 1, 1))
            .with(machine("b", "red", 1, 1))
            .with(resting(machine("c", "red", 1, 1)));
        let _ = trial.init(super::init);
        trial.passes(HOUR);
        trial.event_removal(super::event, "b");
        trial.passes(HOUR);
        assert_eq!(
            usage(&mut trial, &[]),
            ["blue 2.000 2.000", "red 1.000 1.000"]
        );
    }

    /// Turned on again, it charges for as long as it was told what ran, and
    /// from when it is told again.
    #[test]
    fn what_it_was_not_told_of_it_does_not_make_up() {
        let start = || {
            let mut trial = Trial::new().at(midnight());
            let _ = trial.init(super::init);
            trial.event(super::event, machine("a", "blue", 1, 1));
            trial.passes(HOUR);
            trial.event(super::event, machine("b", "red", 1, 1));
            trial
        };
        let again = |off_since, missed_since| Init {
            step: Step::TurnedOn.into(),
            off_since,
            missed_since,
            ..Init::default()
        };
        let turned_on = |trial: &mut Trial<'_>, init: Init| {
            assert_eq!(trial.step(super::init, init), Verdict::Allow);
            trial.passes(HOUR);
            usage(trial, &[])
        };
        // It was off for two hours, an hour after the last it was told.
        let mut trial = start();
        trial.passes(3 * HOUR);
        let off = again(Some(midnight() + 2 * HOUR), None);
        assert_eq!(
            turned_on(&mut trial, off),
            ["blue 3.000 3.000", "red 2.000 2.000"]
        );
        // It missed a change before it was told of red's machine: blue's
        // machine may have been gone from then on, and red's was right.
        let mut trial = start();
        trial.passes(3 * HOUR);
        let missed = again(None, Some(midnight() + HOUR / 2));
        assert_eq!(
            turned_on(&mut trial, missed),
            ["blue 1.500 1.500", "red 4.000 4.000"]
        );
        // It was told of everything: nothing is written.
        let mut trial = start();
        trial.passes(3 * HOUR);
        let rows = trial.cluster().rows("").count();
        let _ = trial.step(super::init, again(None, None));
        assert_eq!(trial.cluster().rows("").count(), rows);
        assert_eq!(
            usage(&mut trial, &[]),
            ["blue 4.000 4.000", "red 3.000 3.000"]
        );
        // Configured while it is off, it knows no more for that.
        let mut trial = start();
        trial.passes(3 * HOUR);
        let off = again(Some(midnight() + 2 * HOUR), None);
        let _ = trial.step(super::init, off.clone());
        trial.passes(3 * HOUR);
        assert_eq!(
            turned_on(&mut trial, off),
            ["blue 3.000 3.000", "red 2.000 2.000"]
        );
    }

    #[test]
    fn another_label_names_other_teams_from_then_on() {
        let both = |id: &str, team: &str, owner: &str| Machine {
            memory: GIB,
            ..running(id, &[("team", team), ("owner", owner)])
        };
        let mut trial = Trial::new().at(midnight()).with(both("a", "blue", "ann"));
        let _ = trial.init(super::init);
        trial.passes(HOUR);
        let mut trial = trial.setting("label", "owner");
        let configured = Init {
            step: Step::Configured.into(),
            ..Init::default()
        };
        assert_eq!(trial.step(super::init, configured), Verdict::Allow);
        trial.passes(HOUR);
        trial.event(super::event, both("b", "blue", "ann"));
        trial.passes(HOUR);
        assert_eq!(
            usage(&mut trial, &[]),
            ["ann 3.000 3.000", "blue 1.000 1.000"]
        );
    }

    #[test]
    fn settings_and_arguments_nobody_could_go_by_are_refused() {
        let init = |key: &str, value: &str| Trial::new().setting(key, value).init(super::init);
        assert_eq!(init("label", "owner"), Verdict::Allow);
        assert_eq!(init("label", ""), refuse!("label names no label"));
        assert_eq!(
            init("lable", "owner"),
            refuse!(
                "there is no setting lable: there are label, price.gib_hour and price.cpu_hour"
            )
        );
        assert_eq!(init("price.gib_hour", "0.005"), Verdict::Allow);
        assert_eq!(init("price.cpu_hour", "4"), Verdict::Allow);
        assert_eq!(
            init("price.cpu_hour", "four cents"),
            refuse!("price.cpu_hour must be a price such as 0.005, not \"four cents\"")
        );
        let mut trial = Trial::new();
        for (name, value, why) in [
            (
                "since",
                "2026-12-30",
                "there is no argument since: it takes from, to, team, by and exact",
            ),
            ("by", "hour", "it tells by day, and not by \"hour\""),
            (
                "from",
                "yesterday",
                "\"yesterday\" is no day such as 2026-12-30",
            ),
            (
                "to",
                "2026-02-30",
                "\"2026-02-30\" is no day such as 2026-12-30",
            ),
        ] {
            let refused = trial.query(super::usage, &[(name, value)]);
            assert_eq!(refused, Err(String::from(why)));
        }
        let none = trial.command(super::forget, &[]);
        assert_eq!(
            none,
            Err(String::from("it takes one argument, before=<day>"))
        );
    }

    /// A label may have a value that is longer than the key of a row: the team
    /// is counted like any other.
    #[test]
    fn a_team_with_the_longest_name_is_counted_too() {
        let long = |last: &str| format!("{}{last}", "\u{10348}".repeat(254));
        let mut trial = Trial::new()
            .at(midnight())
            .with(machine("a", &long("a"), 1, 1));
        let _ = trial.init(super::init);
        trial.passes(HOUR);
        trial.event(super::event, machine("b", &long("b"), 1, 2));
        trial.event(super::event, machine("c", "blue", 1, 4));
        trial.passes(HOUR);
        trial.event_removal(super::event, "a");
        trial.passes(HOUR);
        let all = usage(&mut trial, &[]);
        assert_eq!(all.len(), 3, "{all:?}");
        assert_eq!(all[0], "blue 8.000 2.000");
        for (name, used) in [("a", "2.000 2.000"), ("b", "4.000 2.000")] {
            let of = usage(&mut trial, &[("team", &long(name))]);
            assert!(
                of[0].starts_with("\u{10348}") && of[0].ends_with(used),
                "{of:?}"
            );
            assert_eq!(of.len(), 1);
        }
    }

    #[test]
    fn days_that_are_paid_for_can_be_forgotten() {
        let mut trial = Trial::new().at(midnight());
        let _ = trial.init(super::init);
        trial.event(super::event, machine("a", "blue", 1, 1));
        trial.event(super::event, machine("b", "red", 1, 1));
        trial.passes(3 * DAY);
        trial.event_removal(super::event, "a");
        trial.event_removal(super::event, "b");
        assert_eq!(trial.cluster().rows("used/").count(), 2);
        let answer = trial
            .command(super::forget, &[("before", "2026-12-31")])
            .expect("it does");
        assert_eq!(answer.values("deleted").collect::<Vec<_>>(), ["2"]);
        assert_eq!(answer.values("more").collect::<Vec<_>>(), ["no"]);
        assert_eq!(
            usage(&mut trial, &[]),
            ["blue 48.000 48.000", "red 48.000 48.000"]
        );
    }

    #[test]
    fn a_day_is_read_as_it_is_written() {
        assert_eq!(Date(0).text(), "1970-01-01");
        assert_eq!(Date(20_817).text(), "2026-12-30");
        // Whatever a clock says: it is a day, and not the end of the plugin.
        assert_eq!(Date(u64::MAX / DAY).text(), "584556019-04-03");
        // Every day of 230 years is the one after the day before it.
        let (mut year, mut month, mut day) = (1970, 1, 1);
        for number in 0..84_000 {
            let written = format!("{year:04}-{month:02}-{day:02}");
            assert_eq!(Date(number).text(), written);
            assert_eq!(day_of(&written), Ok(number));
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            let days = match month {
                2 => 28 + u64::from(leap),
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            day += 1;
            if day > days {
                (month, day) = (month + 1, 1);
            }
            if month > 12 {
                (year, month) = (year + 1, 1);
            }
        }
        for wrong in [
            "",
            "2026",
            "2026-12",
            "2026-13-01",
            "26-12-30",
            "2026-1-1",
            "1969-12-31",
        ] {
            assert!(day_of(wrong).is_err(), "{wrong:?}");
        }
    }
}
