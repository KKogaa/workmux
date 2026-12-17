use serde::{Deserialize, Serialize};
use time::{PrimitiveDateTime, Time};

const ALWAYS: &str = "always";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum RunWindow {
    Always,
    Daily { start: Time, end: Time },
}

const fn on_the_hour(hour: u8) -> Time {
    match Time::from_hms(hour, 0, 0) {
        Ok(time) => time,
        Err(_) => panic!("not an hour of the day"),
    }
}

impl Default for RunWindow {
    fn default() -> Self {
        Self::Daily {
            start: on_the_hour(23),
            end: on_the_hour(7),
        }
    }
}

impl TryFrom<String> for RunWindow {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<RunWindow> for String {
    fn from(window: RunWindow) -> Self {
        window.to_string()
    }
}

impl RunWindow {
    pub fn contains(self, time: Time) -> bool {
        match self {
            Self::Always => true,
            Self::Daily { start, end } if start < end => start <= time && time < end,
            Self::Daily { start, end } => time >= start || time < end,
        }
    }

    pub fn opens_after(self, at: PrimitiveDateTime) -> Option<PrimitiveDateTime> {
        let Self::Daily { start, .. } = self else {
            return None;
        };
        if self.contains(at.time()) {
            return None;
        }
        let date = if at.time() < start {
            Some(at.date())
        } else {
            at.date().next_day()
        };
        date.map(|date| date.with_time(start))
    }
}

pub fn parse_clock(value: &str) -> Option<Time> {
    let (hour, minute) = value.split_once(':')?;
    Time::from_hms(hour.parse().ok()?, minute.parse().ok()?, 0).ok()
}

impl std::str::FromStr for RunWindow {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == ALWAYS {
            return Ok(Self::Always);
        }
        value
            .split_once('-')
            .and_then(|(start, end)| Some((parse_clock(start)?, parse_clock(end)?)))
            .filter(|(start, end)| start != end)
            .map(|(start, end)| Self::Daily { start, end })
            .ok_or_else(|| {
                format!(
                    "foreman.window must be HH:MM-HH:MM with different times, or {ALWAYS}; got '{value}'"
                )
            })
    }
}

impl std::fmt::Display for RunWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Always => f.write_str(ALWAYS),
            Self::Daily { start, end } => write!(
                f,
                "{:02}:{:02}-{:02}:{:02}",
                start.hour(),
                start.minute(),
                end.hour(),
                end.minute()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::{Date, Month};

    fn window(value: &str) -> RunWindow {
        value.parse().unwrap()
    }

    fn at(day: u8, clock: &str) -> PrimitiveDateTime {
        let date = Date::from_calendar_date(2026, Month::January, day).unwrap();
        date.with_time(parse_clock(clock).unwrap())
    }

    #[test]
    fn a_window_includes_its_start_and_excludes_its_end() {
        let cases = [
            ("23:00-07:00", "23:00", true),
            ("23:00-07:00", "02:00", true),
            ("23:00-07:00", "06:59", true),
            ("23:00-07:00", "07:00", false),
            ("23:00-07:00", "14:00", false),
            ("23:00-07:00", "22:59", false),
            ("09:00-17:00", "09:00", true),
            ("09:00-17:00", "17:00", false),
            ("09:00-17:00", "02:00", false),
            ("always", "14:00", true),
        ];
        for (value, clock, inside) in cases {
            let time = parse_clock(clock).unwrap();
            assert_eq!(window(value).contains(time), inside, "{value} at {clock}");
        }
    }

    #[test]
    fn the_next_opening_is_the_next_start_time() {
        let night = window("23:00-07:00");
        assert_eq!(night.opens_after(at(1, "14:00")), Some(at(1, "23:00")));
        assert_eq!(night.opens_after(at(1, "02:00")), None);
        let day = window("09:00-17:00");
        assert_eq!(day.opens_after(at(1, "08:00")), Some(at(1, "09:00")));
        assert_eq!(day.opens_after(at(1, "18:00")), Some(at(2, "09:00")));
        assert_eq!(window("always").opens_after(at(1, "14:00")), None);
    }

    #[test]
    fn bad_strings_are_refused_with_the_value() {
        for value in [
            "",
            "23:00",
            "25:00-07:00",
            "23:00-7",
            "07:00-07:00",
            "never",
        ] {
            let error = value.parse::<RunWindow>().unwrap_err();
            assert!(error.contains(&format!("got '{value}'")), "{error}");
        }
        assert_eq!(window("23:00-07:00").to_string(), "23:00-07:00");
    }
}
