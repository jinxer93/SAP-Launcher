//! Recurring-task sweep (port of src/main/scheduler.js).
//!
//! Adds one to-do instance for the latest due occurrence of each enabled
//! schedule. A per-schedule watermark (lastTriggered) means an occurrence is
//! never recreated, even after Clear completed removes its history.
//! New instances go to the top of the list.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;
use serde_json::{json, Value};

use crate::schedule_date::{iso_of, latest_occurrence, parse_iso, Unit};
use crate::schedules::Schedule;
use crate::util::{str_of, truthy};

pub type Watermarks = BTreeMap<String, String>;

pub struct SweepResult {
    pub items: Vec<Value>,
    pub last_triggered: Watermarks,
    pub added: Vec<Value>,
    pub advanced: bool,
}

pub fn sweep(schedules: &[Schedule], items: &[Value], last_triggered: &Watermarks, today: NaiveDate) -> SweepResult {
    let mut state = last_triggered.clone();
    let mut pending: HashSet<String> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::new();
    for x in items {
        let Some(sid) = x.get("scheduleId").filter(|v| truthy(v)).map(str_of) else { continue };
        if !x.get("completed").is_some_and(truthy) {
            pending.insert(sid.clone());
        }
        if let Some(occ) = x.get("occurrenceDate").filter(|v| truthy(v)) {
            seen.insert(format!("{sid}|{}", str_of(occ)));
        }
    }

    let mut added = Vec::new();
    for s in schedules.iter().filter(|s| s.enabled) {
        let (Some(start), Some(unit)) = (parse_iso(&s.start_date), Unit::parse(&s.unit)) else { continue };
        let Some(occurrence) = latest_occurrence(start, s.every, unit, today).map(iso_of) else { continue };
        if state.get(&s.id).is_some_and(|w| !w.is_empty() && *w >= occurrence) {
            continue;
        }
        let key = format!("{}|{occurrence}", s.id);
        // One pending instance per schedule is enough; advancing the watermark
        // keeps a long absence from producing a backlog.
        if pending.contains(&s.id) || seen.contains(&key) {
            state.insert(s.id.clone(), occurrence);
            continue;
        }
        added.push(json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "text": s.text,
            "completed": false,
            "dueDate": occurrence,
            "scheduleId": s.id,
            "occurrenceDate": occurrence,
        }));
        pending.insert(s.id.clone());
        seen.insert(key);
        state.insert(s.id.clone(), occurrence);
    }

    let advanced = state != *last_triggered;
    let items = if added.is_empty() {
        items.to_vec()
    } else {
        added.iter().chain(items.iter()).cloned().collect()
    };
    SweepResult { items, last_triggered: state, added, advanced }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sched(id: &str, every: u32, unit: &str, start: &str, enabled: bool) -> Schedule {
        Schedule { id: id.into(), text: format!("Task {id}"), every, unit: unit.into(), start_date: start.into(), enabled }
    }
    fn day(s: &str) -> NaiveDate {
        parse_iso(s).unwrap()
    }

    #[test]
    fn adds_one_instance_on_top_and_sets_watermark() {
        let s = [sched("sch-a", 1, "weeks", "2026-12-04", true)];
        let items = vec![json!({"id": "1", "text": "old", "completed": false})];
        let r = sweep(&s, &items, &Watermarks::new(), day("2026-12-18"));
        assert_eq!(r.added.len(), 1);
        assert_eq!(r.items.len(), 2);
        assert_eq!(r.items[0]["scheduleId"], "sch-a");
        assert_eq!(r.items[0]["dueDate"], "2026-12-18");
        assert_eq!(r.last_triggered["sch-a"], "2026-12-18");
        assert!(r.advanced);

        // Running again the same day does nothing.
        let r2 = sweep(&s, &r.items, &r.last_triggered, day("2026-12-18"));
        assert!(r2.added.is_empty() && !r2.advanced);
    }

    #[test]
    fn long_absence_creates_only_the_latest_occurrence() {
        let s = [sched("sch-a", 1, "days", "2026-01-01", true)];
        let r = sweep(&s, &[], &Watermarks::new(), day("2026-12-18"));
        assert_eq!(r.added.len(), 1);
        assert_eq!(r.added[0]["occurrenceDate"], "2026-12-18");
    }

    #[test]
    fn pending_instance_blocks_new_one_but_advances_watermark() {
        let s = [sched("sch-a", 1, "days", "2026-12-01", true)];
        let items = vec![json!({"id": "1", "text": "x", "completed": false, "scheduleId": "sch-a", "occurrenceDate": "2026-12-17"})];
        let mut wm = Watermarks::new();
        wm.insert("sch-a".into(), "2026-12-17".into());
        let r = sweep(&s, &items, &wm, day("2026-12-18"));
        assert!(r.added.is_empty());
        assert!(r.advanced);
        assert_eq!(r.last_triggered["sch-a"], "2026-12-18");
    }

    #[test]
    fn completed_history_and_watermark_prevent_recreation() {
        let s = [sched("sch-a", 1, "weeks", "2026-12-18", true)];
        let items = vec![json!({"id": "1", "text": "x", "completed": true, "scheduleId": "sch-a", "occurrenceDate": "2026-12-18"})];
        let r = sweep(&s, &items, &Watermarks::new(), day("2026-12-18"));
        assert!(r.added.is_empty());
        // After Clear completed, the watermark alone still blocks it.
        let r2 = sweep(&s, &[], &r.last_triggered, day("2026-12-20"));
        assert!(r2.added.is_empty());
    }

    #[test]
    fn disabled_and_future_schedules_are_skipped() {
        let s = [sched("sch-a", 1, "days", "2026-12-01", false), sched("sch-b", 1, "days", "2027-01-01", true)];
        let r = sweep(&s, &[], &Watermarks::new(), day("2026-12-18"));
        assert!(r.added.is_empty() && !r.advanced);
    }
}
