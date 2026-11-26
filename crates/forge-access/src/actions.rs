//! Lore's actions and the role presets lore-forge presents on top of them.

use std::fmt;
use std::str::FromStr;

/// An action Lore checks on a repository. Lore checks each one literally: none implies
/// another, except that any grant implies [`Action::Read`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    Read,
    Write,
    Owner,
    Admin,
    Migrate,
    PushProtected,
    SetProtected,
    Obliterate,
    Presign,
}

impl Action {
    pub const ALL: [Action; 9] = [
        Action::Read,
        Action::Write,
        Action::Owner,
        Action::Admin,
        Action::Migrate,
        Action::PushProtected,
        Action::SetProtected,
        Action::Obliterate,
        Action::Presign,
    ];

    /// The name Lore uses in tokens.
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Read => "read",
            Action::Write => "write",
            Action::Owner => "owner",
            Action::Admin => "admin",
            Action::Migrate => "migrate",
            Action::PushProtected => "push-protected",
            Action::SetProtected => "set-protected",
            Action::Obliterate => "obliterate",
            Action::Presign => "presign",
        }
    }

    fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("unknown Lore action '{0}'")]
pub struct UnknownAction(pub String);

impl FromStr for Action {
    type Err = UnknownAction;
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Action::ALL
            .into_iter()
            .find(|action| action.as_str() == name)
            .ok_or_else(|| UnknownAction(name.to_owned()))
    }
}

/// A set of actions held on one repository. A non-empty set always contains
/// [`Action::Read`], since any grant implies it, so sets compare by what they allow.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ActionSet(u16);

impl ActionSet {
    pub const EMPTY: ActionSet = ActionSet(0);

    pub fn of(actions: &[Action]) -> Self {
        actions.iter().fold(Self::EMPTY, |set, action| set.with(*action))
    }

    pub fn with(self, action: Action) -> Self {
        ActionSet(self.0 | action.bit() | Action::Read.bit())
    }

    pub fn union(self, other: ActionSet) -> Self {
        ActionSet(self.0 | other.0)
    }

    pub fn contains(self, action: Action) -> bool {
        self.0 & action.bit() != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The actions in a stable order.
    pub fn to_vec(self) -> Vec<Action> {
        Action::ALL.into_iter().filter(|action| self.contains(*action)).collect()
    }

    pub fn names(self) -> Vec<&'static str> {
        self.to_vec().into_iter().map(Action::as_str).collect()
    }

    /// Parses a space-separated list, as stored in `grants.extra_actions`. Unknown names are
    /// skipped and logged, so a stored value from a newer version never widens access.
    pub fn parse_lenient(list: &str) -> Self {
        list.split_ascii_whitespace()
            .filter_map(|name| match name.parse::<Action>() {
                Ok(action) => Some(action),
                Err(error) => {
                    tracing::warn!("ignoring stored grant: {error}");
                    None
                }
            })
            .fold(Self::EMPTY, ActionSet::with)
    }

    /// The space-separated form stored in `grants.extra_actions`. `read` is left out, being
    /// implied.
    pub fn to_stored(self) -> String {
        Action::ALL
            .into_iter()
            .filter(|action| *action != Action::Read && self.contains(*action))
            .map(Action::as_str)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl fmt::Debug for ActionSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.names()).finish()
    }
}

/// A named bundle of actions, the way permissions are shown to people.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Preset {
    Reader,
    Writer,
    Maintainer,
    Admin,
    Owner,
}

impl Preset {
    pub const ALL: [Preset; 5] = [
        Preset::Reader,
        Preset::Writer,
        Preset::Maintainer,
        Preset::Admin,
        Preset::Owner,
    ];

    /// The Lore actions a preset grants. No preset includes `push-protected`: on a
    /// review-gated branch lore-forge's landing identity is the only holder.
    pub fn actions(self) -> ActionSet {
        use Action::*;
        match self {
            Preset::Reader => ActionSet::of(&[Read]),
            Preset::Writer => ActionSet::of(&[Write]),
            Preset::Maintainer => ActionSet::of(&[Write, SetProtected]),
            Preset::Admin => ActionSet::of(&[Write, Admin]),
            Preset::Owner => ActionSet::of(&[Write, Owner]),
        }
    }

    /// The name stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Preset::Reader => "reader",
            Preset::Writer => "writer",
            Preset::Maintainer => "maintainer",
            Preset::Admin => "admin",
            Preset::Owner => "owner",
        }
    }

    pub fn parse(name: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|preset| preset.as_str() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_includes_write_because_lore_does_not_imply_it() {
        assert!(Preset::Owner.actions().contains(Action::Write));
        assert!(Preset::Owner.actions().contains(Action::Owner));
    }

    #[test]
    fn no_preset_holds_push_protected() {
        for preset in Preset::ALL {
            assert!(!preset.actions().contains(Action::PushProtected), "{preset:?}");
        }
    }

    #[test]
    fn any_grant_lists_read() {
        assert_eq!(Preset::Writer.actions().names(), ["read", "write"]);
        assert!(ActionSet::EMPTY.names().is_empty());
    }

    #[test]
    fn stored_form_round_trips_and_ignores_unknown_names() {
        let set = ActionSet::of(&[Action::Obliterate, Action::Presign]);
        assert_eq!(ActionSet::parse_lenient(&set.to_stored()), set);
        assert_eq!(ActionSet::parse_lenient("presign fly"), ActionSet::of(&[Action::Presign]));
    }
}
