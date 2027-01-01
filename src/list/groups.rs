//! Group by (SORT and the empty space's right-click menu): the list's items under headings, as in
//! Explorer. By Date modified ("Today", "Yesterday", "Last week"…) or by Type ("PNG File", "File
//! folder"). The items keep the tab's sort inside each group. Clicking a heading folds the group
//! shut: its items leave the list (so the arrows, Ctrl+A and Shift-clicks pass over them) until it's
//! clicked again.
//!
//! Each tab has its own grouping, as it has its own sort. Groups show in Details and the icon views;
//! List and Tree show the items as usual, and so do This PC, Home and the duplicates.

use std::collections::{HashMap, HashSet};

use crate::folder::Entry;
use crate::sortwin::sortrecipe::{year_month, Clock};

/// What the list is grouped by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GroupBy {
    #[default]
    None,
    Date,
    Type,
}

impl GroupBy {
    /// As settings.json writes it.
    pub fn key(self) -> &'static str {
        match self {
            GroupBy::None => "none",
            GroupBy::Date => "date",
            GroupBy::Type => "type",
        }
    }

    pub fn from_key(s: &str) -> GroupBy {
        match s.to_ascii_lowercase().as_str() {
            "date" => GroupBy::Date,
            "type" => GroupBy::Type,
            _ => GroupBy::None,
        }
    }

    pub fn is_none(&self) -> bool {
        *self == GroupBy::None
    }
}

impl serde::Serialize for GroupBy {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.key())
    }
}

impl<'de> serde::Deserialize<'de> for GroupBy {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<GroupBy, D::Error> {
        // (Anything this Glint doesn't know is no grouping, not an error.)
        Ok(String::deserialize(d).map(|s| GroupBy::from_key(&s)).unwrap_or_default())
    }
}

/// One heading and the items under it.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// What tells it apart (lower case), for remembering it's folded.
    pub key: String,
    /// The heading ("Today", "PNG File").
    pub name: String,
    /// Its first item's row in the tab's `view`.
    pub start: usize,
    /// How many of its items are in the view: 0 while it's folded.
    pub len: usize,
    /// How many items it has (the number in brackets).
    pub total: usize,
    pub folded: bool,
}

/// The date groups, newest first, as Explorer names them.
const DATE_NAMES: [&str; 9] = [
    "In the future",
    "Today",
    "Yesterday",
    "Earlier this week",
    "Last week",
    "Earlier this month",
    "Last month",
    "Earlier this year",
    "A long time ago",
];

/// Which date group the time `t` (a FILETIME) falls in, as an index into `DATE_NAMES`. Weeks start
/// on Monday. Unknown times (0) go with the oldest.
pub fn date_group(t: u64, clock: &Clock) -> usize {
    if t == 0 {
        return 8;
    }
    let today = clock.day(clock.now);
    let day = clock.day(t);
    // (Day 0, 1 January 1601, was a Monday.)
    let week = today.div_euclid(7);
    let (ty, tm) = year_month(today);
    let (y, m) = year_month(day);
    let month = |y: i64, m: i64| y * 12 + m;
    if day > today {
        0
    } else if day == today {
        1
    } else if day == today - 1 {
        2
    } else if day.div_euclid(7) == week {
        3
    } else if day.div_euclid(7) == week - 1 {
        4
    } else if month(y, m) == month(ty, tm) {
        5
    } else if month(y, m) == month(ty, tm) - 1 {
        6
    } else if y == ty {
        7
    } else {
        8
    }
}

/// Puts `view` (already sorted) in groups, keeping the sort inside each, and takes the items of
/// folded groups (their keys in `folded`) out of it. Returns the groups in order.
pub fn group(entries: &[Entry], view: &mut Vec<u32>, by: GroupBy, folded: &HashSet<String>, clock: &Clock) -> Vec<Group> {
    if by.is_none() || view.is_empty() {
        return Vec::new();
    }
    // Each item's group: an order to put the groups in, the key and the heading.
    let of = |e: &Entry| -> (String, String) {
        match by {
            GroupBy::Date => {
                let g = date_group(e.modified, clock);
                (format!("{g}"), DATE_NAMES[g].to_string())
            }
            _ => {
                let name = if e.type_name().is_empty() { "Unknown".to_string() } else { e.type_name().to_string() };
                (name.to_lowercase(), name)
            }
        }
    };
    let mut tagged: Vec<(String, String, u32)> = view.iter().map(|&i| {
        let (k, n) = of(&entries[i as usize]);
        (k, n, i)
    }).collect();
    // Stable: the sort stays inside each group. Date keys are "0".."8" (newest first); types go
    // A to Z in the user's language, as the Name sort does ("Ä…" among the a's in German).
    if by == GroupBy::Date {
        tagged.sort_by(|a, b| a.0.cmp(&b.0));
    } else {
        // (Many items, a few types: each one's sort key once.)
        let mut keys = HashMap::new();
        for (k, ..) in &tagged {
            if !keys.contains_key(k) {
                keys.insert(k.clone(), crate::folder::natural_key(k));
            }
        }
        tagged.sort_by(|a, b| if a.0 == b.0 { std::cmp::Ordering::Equal } else { keys[&a.0].cmp(&keys[&b.0]) });
    }
    let mut groups: Vec<Group> = Vec::new();
    view.clear();
    for (key, name, i) in tagged {
        if groups.last().is_none_or(|g| g.key != key) {
            let is_folded = folded.contains(&key);
            groups.push(Group { key, name, start: view.len(), len: 0, total: 0, folded: is_folded });
        }
        let g = groups.last_mut().expect("just pushed");
        g.total += 1;
        if !g.folded {
            g.len += 1;
            view.push(i);
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::EntryKind;
    use crate::sortwin::sortrecipe::Zone;
    use std::sync::Arc;

    const DAY: u64 = 864_000_000_000;

    /// Noon on day `d` (days since 1 January 1601, a Monday).
    fn at(d: i64) -> u64 {
        d as u64 * DAY + DAY / 2
    }

    /// Monday 14 December 2026 (days since 1601), as the mockups had it.
    fn monday() -> i64 {
        // 1 January 1970 is day 134774; 14 December 2026 is 20801 days later.
        134_774 + 20_801
    }

    fn clock() -> Clock {
        Clock { now: at(monday()), offset: 0, zone: Zone::Fixed }
    }

    fn entry(name: &str, modified: u64, type_name: &str) -> Entry {
        Entry {
            name: name.into(),
            lower: name.to_lowercase().into(),
            kind: EntryKind::File,
            size: 0,
            modified,
            created: 0,
            attributes: 0,
            about: crate::folder::FileType::new(String::new(), Arc::from(type_name)),
            rare: None,
        }
    }

    /// Type headings follow the user's language, as the Name sort does, not raw bytes.
    #[test]
    fn type_groups_go_in_the_languages_order() {
        let es = vec![entry("z.zip", 0, "ZIP-komprimierter Ordner"), entry("a.xls", 0, "\u{c4}hnliche Tabelle"), entry("b.txt", 0, "Textdokument")];
        let mut view: Vec<u32> = (0..3).collect();
        let groups = group(&es, &mut view, GroupBy::Type, &HashSet::new(), &clock());
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["\u{c4}hnliche Tabelle", "Textdokument", "ZIP-komprimierter Ordner"]);
    }

    #[test]
    fn the_day_is_a_monday() {
        // A sanity check on the test's own dates: 14 December 2026 is a Monday.
        assert_eq!(monday().rem_euclid(7), 0);
        assert_eq!(year_month(monday()), (2026, 12));
    }

    #[test]
    fn dates_fall_in_explorers_groups() {
        let c = clock();
        let d = monday();
        let name = |t| DATE_NAMES[date_group(t, &c)];
        assert_eq!(name(at(d + 1)), "In the future");
        assert_eq!(name(at(d)), "Today");
        assert_eq!(name(at(d - 1)), "Yesterday", "Sunday: yesterday, though it was last week");
        assert_eq!(name(at(d - 3)), "Last week");
        assert_eq!(name(at(d - 7)), "Last week", "last Monday");
        assert_eq!(name(at(d - 8)), "Earlier this month");
        assert_eq!(name(at(d - 13)), "Earlier this month", "1 December");
        assert_eq!(name(at(d - 14)), "Last month", "30 November");
        assert_eq!(name(at(d - 50)), "Earlier this year");
        assert_eq!(name(at(d - 400)), "A long time ago");
        assert_eq!(name(0), "A long time ago", "no date");
        // Midweek: Wednesday's Monday is earlier this week.
        let wed = Clock { now: at(d + 2), ..c };
        assert_eq!(DATE_NAMES[date_group(at(d), &wed)], "Earlier this week");
        assert_eq!(DATE_NAMES[date_group(at(d + 1), &wed)], "Yesterday");
    }

    #[test]
    fn groups_keep_the_sort_inside_and_fold() {
        let d = monday();
        let es = vec![
            entry("a.png", at(d - 400), "PNG File"),
            entry("b.txt", at(d), "Text Document"),
            entry("c.png", at(d), "PNG File"),
            entry("d.txt", at(d - 1), "Text Document"),
        ];
        let mut view = vec![0, 1, 2, 3];
        let g = group(&es, &mut view, GroupBy::Date, &HashSet::new(), &clock());
        assert_eq!(view, [1, 2, 3, 0]);
        let names: Vec<_> = g.iter().map(|g| (g.name.as_str(), g.start, g.len)).collect();
        assert_eq!(names, [("Today", 0, 2), ("Yesterday", 2, 1), ("A long time ago", 3, 1)]);

        let mut view = vec![3, 2, 1, 0];
        let g = group(&es, &mut view, GroupBy::Type, &HashSet::new(), &clock());
        assert_eq!(view, [2, 0, 3, 1], "PNG File before Text Document, each in the sort's order");
        assert_eq!(g[0].name, "PNG File");

        // Folded: the heading stays, its items leave the view.
        let mut view = vec![0, 1, 2, 3];
        let folded: HashSet<String> = ["png file".to_string()].into();
        let g = group(&es, &mut view, GroupBy::Type, &folded, &clock());
        assert_eq!(view, [1, 3]);
        assert_eq!((g[0].folded, g[0].len, g[0].total, g[1].start), (true, 0, 2, 0));

        // None: nothing changes.
        let mut view = vec![3, 1];
        assert!(group(&es, &mut view, GroupBy::None, &HashSet::new(), &clock()).is_empty());
        assert_eq!(view, [3, 1]);
    }
}
