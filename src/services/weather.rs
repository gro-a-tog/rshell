//! Bounded weather requests for the bar.

use std::time::Duration;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reading {
    pub condition: String,
    pub temperature: i16,
}

pub fn fetch() -> Option<Reading> {
    let args = [
        "--disable",
        "--silent",
        "--fail",
        "--max-time",
        "8",
        "--max-filesize",
        "1024",
        "https://wttr.in/Lima?format=%25C%3B%25t&m",
    ]
    .map(str::to_owned);
    let response = super::volume::run_bounded("curl", &args, Duration::from_secs(9)).ok()?;
    parse(&response)
}

fn parse(response: &str) -> Option<Reading> {
    let (condition, temperature) = response.trim().split_once(';')?;
    let condition = condition.trim();
    if condition.is_empty() || condition.len() > 80 || condition.chars().any(char::is_control) {
        return None;
    }
    let temperature = temperature.trim().strip_suffix("°C")?.trim().parse().ok()?;
    (-100..=70).contains(&temperature).then(|| Reading {
        condition: condition.to_owned(),
        temperature,
    })
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_weather_parse_reading_and_rejects_error_responses() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse("Partly cloudy;+21°C\n"),
            Some(Reading {
                condition: "Partly cloudy".into(),
                temperature: 21,
            })
        );
        assert_eq!(
            parse("Clear;-12°C")
                .ok_or("Should parse a negative temperature")?
                .temperature,
            -12
        );
        assert_eq!(parse("Unknown location"), None);
        assert_eq!(parse("Clear;99°C"), None);
        assert_eq!(parse("Clear;75°F"), None);

        Ok(())
    }
}

// endregion: --- Tests
