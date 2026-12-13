//! Bandwidth schedule evaluator for automatic Turtle / Alternative speed limits.
//!
//! Pure-Rust time-of-day & day-of-week schedule supporting overnight windows
//! (e.g. `23:00` -> `07:00`) without requiring external timezone crates.

/// Days-of-week bitmask flags (Mon = bit 0 .. Sun = bit 6).
pub const DAY_MON: u8 = 1 << 0;
pub const DAY_TUE: u8 = 1 << 1;
pub const DAY_WED: u8 = 1 << 2;
pub const DAY_THU: u8 = 1 << 3;
pub const DAY_FRI: u8 = 1 << 4;
pub const DAY_SAT: u8 = 1 << 5;
pub const DAY_SUN: u8 = 1 << 6;
pub const DAYS_ALL: u8 = 0b0111_1111;
pub const DAYS_WEEKDAYS: u8 = DAY_MON | DAY_TUE | DAY_WED | DAY_THU | DAY_FRI;
pub const DAYS_WEEKEND: u8 = DAY_SAT | DAY_SUN;

/// Recurring schedule specifying when alternative (Turtle Mode) bandwidth limits apply.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BandwidthSchedule {
    /// Whether the scheduler is active.
    pub enabled: bool,
    /// Bitmask of active weekdays (`DAY_MON..DAY_SUN`).
    pub days_mask: u8,
    /// Start hour (`0..=23`).
    pub start_hour: u8,
    /// Start minute (`0..=59`).
    pub start_minute: u8,
    /// End hour (`0..=23`).
    pub end_hour: u8,
    /// End minute (`0..=59`).
    pub end_minute: u8,
}

impl Default for BandwidthSchedule {
    fn default() -> Self {
        Self {
            enabled: false,
            days_mask: DAYS_ALL,
            start_hour: 8,
            start_minute: 0,
            end_hour: 22,
            end_minute: 0,
        }
    }
}

impl BandwidthSchedule {
    /// Evaluates whether the schedule is active at the given weekday (`0 = Mon .. 6 = Sun`),
    /// hour (`0..=23`), and minute (`0..=59`).
    pub fn is_active_at(&self, weekday_mon0: u8, hour: u8, minute: u8) -> bool {
        if !self.enabled || weekday_mon0 > 6 {
            return false;
        }
        let start = (self.start_hour.min(23) as u16) * 60 + (self.start_minute.min(59) as u16);
        let end = (self.end_hour.min(23) as u16) * 60 + (self.end_minute.min(59) as u16);
        let now = (hour.min(23) as u16) * 60 + (minute.min(59) as u16);

        let today_bit = 1u8 << weekday_mon0;
        let yesterday_bit = 1u8 << ((weekday_mon0 + 6) % 7);

        if start == end {
            // 24-hour window on enabled days
            return (self.days_mask & today_bit) != 0;
        }

        if start < end {
            // Same-day window: [start, end)
            (self.days_mask & today_bit) != 0 && now >= start && now < end
        } else {
            // Overnight window: [start, 24:00) on start day OR [00:00, end) on following day
            ((self.days_mask & today_bit) != 0 && now >= start)
                || ((self.days_mask & yesterday_bit) != 0 && now < end)
        }
    }

    /// Evaluates whether the schedule is active at the current UTC wall-clock time.
    pub fn is_active_now_utc(&self) -> bool {
        if !self.enabled {
            return false;
        }
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // 1970-01-01 was a Thursday (index 3 in Mon=0..Sun=6).
        let days_since_epoch = secs / 86_400;
        let weekday_mon0 = ((days_since_epoch + 3) % 7) as u8;
        let secs_in_day = secs % 86_400;
        let hour = (secs_in_day / 3_600) as u8;
        let minute = ((secs_in_day % 3_600) / 60) as u8;
        self.is_active_at(weekday_mon0, hour, minute)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_same_day_schedule() {
        let sched = BandwidthSchedule {
            enabled: true,
            days_mask: DAYS_WEEKDAYS,
            start_hour: 9,
            start_minute: 0,
            end_hour: 17,
            end_minute: 30,
        };
        // Monday 09:00 -> active
        assert!(sched.is_active_at(0, 9, 0));
        // Monday 17:29 -> active
        assert!(sched.is_active_at(0, 17, 29));
        // Monday 17:30 -> inactive
        assert!(!sched.is_active_at(0, 17, 30));
        // Saturday 12:00 -> inactive
        assert!(!sched.is_active_at(5, 12, 0));
    }

    #[test]
    fn test_overnight_schedule() {
        let sched = BandwidthSchedule {
            enabled: true,
            days_mask: DAY_FRI,
            start_hour: 23,
            start_minute: 0,
            end_hour: 7,
            end_minute: 0,
        };
        // Friday 23:30 -> active
        assert!(sched.is_active_at(4, 23, 30));
        // Saturday 03:00 (spillover from Friday) -> active
        assert!(sched.is_active_at(5, 3, 0));
        // Saturday 07:00 -> inactive
        assert!(!sched.is_active_at(5, 7, 0));
        // Friday 03:00 (spillover from Thursday, not enabled) -> inactive
        assert!(!sched.is_active_at(4, 3, 0));
    }

    #[test]
    fn test_disabled_schedule() {
        let sched = BandwidthSchedule {
            enabled: false,
            ..Default::default()
        };
        assert!(!sched.is_active_at(0, 12, 0));
    }
}
