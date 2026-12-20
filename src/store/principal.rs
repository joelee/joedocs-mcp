//! Who made an admin request: an admin token (deprecated since 0.5.1) or a
//! signed-in user. The admin API and the web interface carry one [`Admin`]
//! from the credential check to the audit row and to the author of any
//! change.

use super::Error;
use crate::db::{AdminTokenRow, GlobalRole, UserRow};

/// A change a signed-in person may not make to themselves (JD-148
/// AMD02-D-03): another admin makes it. An admin token and the local
/// `joedocs user` and `joedocs project` commands are not a person, so may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfChange {
    /// Setting their global role.
    GlobalRole,
    /// Setting or clearing their project role, on any project.
    ProjectRole,
    /// Disabling themselves.
    Disable,
    /// Resetting their authenticator.
    ResetTotp,
}

impl SelfChange {
    /// What the refusal says the person cannot do.
    fn what(self) -> &'static str {
        match self {
            Self::GlobalRole => "change your own global role",
            Self::ProjectRole => "change your own project role",
            Self::Disable => "disable yourself",
            Self::ResetTotp => "reset your own authenticator",
        }
    }
}

/// The caller of an admin API route or web page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admin {
    /// An admin token, with its session.
    Token(AdminTokenRow),
    /// A signed-in user.
    User(UserRow),
}

impl Admin {
    /// The credential's ID, written to the audit log's key column.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Token(token) => &token.id,
            Self::User(user) => &user.id,
        }
    }

    /// The token's or user's name: the audit log's key name and the author
    /// of changes made from the web interface.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Token(token) => &token.name,
            Self::User(user) => &user.name,
        }
    }

    /// The caller's global role (JD-148 REQ-12): an admin token is a
    /// global admin.
    #[must_use]
    pub fn global_role(&self) -> GlobalRole {
        match self {
            Self::Token(_) => GlobalRole::Admin,
            Self::User(user) => user.role,
        }
    }

    /// The admin token, when the caller used one.
    #[must_use]
    pub fn token(&self) -> Option<&AdminTokenRow> {
        match self {
            Self::Token(token) => Some(token),
            Self::User(_) => None,
        }
    }

    /// The user, when the caller signed in as one.
    #[must_use]
    pub fn user(&self) -> Option<&UserRow> {
        match self {
            Self::Token(_) => None,
            Self::User(user) => Some(user),
        }
    }

    /// Whether the caller is the signed-in user named `name`.
    #[must_use]
    pub fn is_user(&self, name: &str) -> bool {
        self.user().is_some_and(|user| user.name == name)
    }

    /// Refuses `change` to the user `name` when the caller is that user,
    /// signed in (JD-148 AMD02-D-03), before anything changes.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] naming `user`, saying another admin must
    /// do it.
    pub fn refuse_self_change(&self, name: &str, change: SelfChange) -> Result<(), Error> {
        if self.is_user(name) {
            return Err(Error::invalid(
                "user",
                format!("you cannot {}; another admin must do it", change.what()),
            ));
        }
        Ok(())
    }
}
