use std::fmt;
use std::time::Duration;

use async_nats::ServerAddr;

const STABILIZATION_PERIOD: &str = "LIBRARY_WATCHER_STABILIZATION_PERIOD";
const DEFAULT_STABILIZATION_PERIOD: Duration = Duration::from_secs(30);
const NATS_URL: &str = "NATS_URL";

/// The library watcher's configuration, read once at startup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    /// How long a path must go without an event before the library watcher reports the path.
    pub stabilization_period: Duration,
    /// The NATS server that carries the library list, the library events and the file changes.
    pub nats_url: ServerAddr,
}

impl Settings {
    /// Reads the settings from the environment.
    ///
    /// # Errors
    ///
    /// Returns an error that names the variable when `NATS_URL` holds no NATS URL, or when
    /// `LIBRARY_WATCHER_STABILIZATION_PERIOD` holds anything but a whole number of seconds from 1
    /// to 2147483647.
    pub fn from_env() -> Result<Self, SettingsError> {
        Self::from_lookup(|name| {
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
        })
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let stabilization_period = match lookup(STABILIZATION_PERIOD) {
            None => DEFAULT_STABILIZATION_PERIOD,
            // The server reads the same variable as a Java `int`.
            Some(value) => match value.parse::<i32>() {
                Ok(seconds) if seconds > 0 => Duration::from_secs(seconds.unsigned_abs().into()),
                _ => {
                    return Err(SettingsError {
                        variable: STABILIZATION_PERIOD,
                        value: Some(value),
                        expected: "a whole number of seconds from 1 to 2147483647",
                    });
                }
            },
        };
        let value = lookup(NATS_URL);
        let Some(nats_url) = value
            .as_deref()
            .and_then(|url| url.parse::<ServerAddr>().ok())
            // The library watcher's NATS client has no WebSocket support.
            .filter(|address| !address.host().is_empty() && !address.is_websocket())
        else {
            return Err(SettingsError {
                variable: NATS_URL,
                value,
                expected: "the URL of the NATS server, such as nats://nats:4222",
            });
        };

        Ok(Self {
            stabilization_period,
            nats_url,
        })
    }
}

/// A setting is missing or holds a value that the library watcher cannot use.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsError {
    variable: &'static str,
    value: Option<String>,
    expected: &'static str,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.value {
            Some(value) => write!(
                formatter,
                "{} must be {}, not {value:?}",
                self.variable, self.expected
            ),
            None => write!(formatter, "{} must be {}", self.variable, self.expected),
        }
    }
}

impl std::error::Error for SettingsError {}

#[cfg(test)]
mod tests {
    use super::*;

    const NATS: &str = "nats://nats:4222";

    fn settings_from(variables: &[(&str, &str)]) -> Result<Settings, SettingsError> {
        Settings::from_lookup(|name| {
            variables
                .iter()
                .find(|(variable, _)| *variable == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    fn settings_with(stabilization_period: Option<&str>) -> Result<Settings, SettingsError> {
        match stabilization_period {
            None => settings_from(&[(NATS_URL, NATS)]),
            Some(value) => settings_from(&[(NATS_URL, NATS), (STABILIZATION_PERIOD, value)]),
        }
    }

    #[test]
    fn should_wait_thirty_seconds_when_the_stabilization_period_is_unset() {
        let settings = settings_with(None).unwrap();

        assert_eq!(settings.stabilization_period, Duration::from_secs(30));
    }

    #[test]
    fn should_wait_the_configured_stabilization_period_when_the_variable_holds_a_positive_integer()
    {
        let settings = settings_with(Some("45")).unwrap();

        assert_eq!(settings.stabilization_period, Duration::from_secs(45));
    }

    #[test]
    fn should_reject_the_stabilization_period_when_the_value_is_not_a_positive_integer() {
        for value in ["0", "-5", "1.5", "thirty", ""] {
            assert!(
                settings_with(Some(value)).is_err(),
                "the stabilization period {value:?} must be rejected"
            );
        }
    }

    #[test]
    fn should_wait_the_largest_stabilization_period_when_the_variable_holds_the_largest_java_int() {
        let settings = settings_with(Some("2147483647")).unwrap();

        assert_eq!(
            settings.stabilization_period,
            Duration::from_secs(2_147_483_647)
        );
    }

    #[test]
    fn should_reject_the_stabilization_period_when_the_value_exceeds_the_largest_java_int() {
        for value in ["2147483648", "18446744073709551615"] {
            assert!(
                settings_with(Some(value)).is_err(),
                "the stabilization period {value:?} must be rejected"
            );
        }
    }

    #[test]
    fn should_name_the_variable_when_the_stabilization_period_is_rejected() {
        let error = settings_with(Some("0")).unwrap_err();

        assert!(
            error.to_string().contains(STABILIZATION_PERIOD),
            "{error} must name {STABILIZATION_PERIOD}"
        );
    }

    #[test]
    fn should_connect_to_the_configured_nats_server_when_nats_url_holds_a_nats_url() {
        let settings = settings_from(&[(NATS_URL, NATS)]).unwrap();

        assert_eq!(settings.nats_url, NATS.parse().unwrap());
    }

    #[test]
    fn should_refuse_to_start_when_nats_url_is_unset() {
        let error = settings_from(&[]).unwrap_err();

        assert!(
            error.to_string().contains(NATS_URL),
            "{error} must name {NATS_URL}"
        );
    }

    #[test]
    fn should_reject_nats_url_when_the_value_is_not_a_nats_url() {
        for value in [
            "http://nats:4222",
            "nats://nats:port",
            "nats://:4222",
            "",
            "ws://nats:4222",
            "wss://nats:4222",
        ] {
            let error = settings_from(&[(NATS_URL, value)]).unwrap_err();

            assert!(
                error.to_string().contains(NATS_URL),
                "{error} must name {NATS_URL} for {value:?}"
            );
        }
    }
}
