use std::fmt;
use std::num::NonZeroU64;
use std::time::Duration;

const STABILIZATION_PERIOD: &str = "LIBRARY_WATCHER_STABILIZATION_PERIOD";
const DEFAULT_STABILIZATION_PERIOD: Duration = Duration::from_secs(30);

/// The library watcher's configuration, read once at startup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    /// How long a path must go without an event before the library watcher reports the path.
    pub stabilization_period: Duration,
}

impl Settings {
    /// Reads the settings from the environment.
    ///
    /// # Errors
    ///
    /// Returns an error that names the variable when a variable holds anything but a positive
    /// whole number of seconds.
    pub fn from_env() -> Result<Self, SettingsError> {
        Self::from_lookup(|name| {
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
        })
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let stabilization_period = match lookup(STABILIZATION_PERIOD) {
            None => DEFAULT_STABILIZATION_PERIOD,
            Some(value) => match value.parse::<NonZeroU64>() {
                Ok(seconds) => Duration::from_secs(seconds.get()),
                Err(_) => {
                    return Err(SettingsError {
                        variable: STABILIZATION_PERIOD,
                        value,
                    });
                }
            },
        };

        Ok(Self {
            stabilization_period,
        })
    }
}

/// A setting holds a value that the library watcher cannot use.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsError {
    variable: &'static str,
    value: String,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} must be a positive whole number of seconds, not {:?}",
            self.variable, self.value
        )
    }
}

impl std::error::Error for SettingsError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_with(value: Option<&str>) -> Result<Settings, SettingsError> {
        Settings::from_lookup(|name| {
            assert_eq!(name, STABILIZATION_PERIOD);
            value.map(str::to_owned)
        })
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
    fn should_name_the_variable_when_the_stabilization_period_is_rejected() {
        let error = settings_with(Some("0")).unwrap_err();

        assert!(
            error.to_string().contains(STABILIZATION_PERIOD),
            "{error} must name {STABILIZATION_PERIOD}"
        );
    }
}
