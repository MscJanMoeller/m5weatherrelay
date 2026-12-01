//! The values that cross the boundary of the Improv service.

use improv_wifi_embedded::State;

/// Progress of Wi-Fi provisioning over Improv.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SetupStatus {
    #[default]
    Idle,
    /// The button authorized setup.
    Authorized,
    /// Credentials were submitted and a connection is being attempted.
    Provisioning,
}

impl From<State> for SetupStatus {
    /// Only the states a user is waiting on are reported.
    fn from(state: State) -> Self {
        match state {
            State::Authorized => Self::Authorized,
            State::Provisioning => Self::Provisioning,
            State::AuthorizationRequired | State::Provisioned => Self::Idle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_or_unauthorized_setup_is_idle() {
        assert_eq!(
            SetupStatus::from(State::AuthorizationRequired),
            SetupStatus::Idle
        );
        assert_eq!(SetupStatus::from(State::Provisioned), SetupStatus::Idle);
        assert_eq!(
            SetupStatus::from(State::Authorized),
            SetupStatus::Authorized
        );
        assert_eq!(
            SetupStatus::from(State::Provisioning),
            SetupStatus::Provisioning
        );
    }
}
