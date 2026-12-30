//! Looking after the install itself: letting somebody who is locked out back in.

mod recover;

pub use recover::{ChangeEmail, ResetPassword, ResetTwoFactor};
