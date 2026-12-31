use std::io::{IsTerminal, stdin};

use podnest_actions::{
    Cx, ROLE_OWNER,
    areas::system::{ChangeEmail, ResetPassword, ResetTwoFactor},
    instance_team,
};
use podnest_api::routes::auth::password::{clean_email, hash_password};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::{members, users},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect},
};

use super::change;

pub async fn reset_password(cx: &Cx, email: Option<String>) -> Result<()> {
    let user = find(cx, email).await?;
    let password = ask_password(&user.email)?;
    let password_hash = hash_password(password).await?.into();
    change(cx, ResetPassword { user_id: user.id, password_hash }).await?;
    println!("The password of {} is changed. They are signed out everywhere.", user.email);
    warn_if_disabled(user.disabled_at);
    Ok(())
}

pub async fn reset_two_factor(cx: &Cx, email: Option<String>) -> Result<()> {
    let user = find(cx, email).await?;
    change(cx, ResetTwoFactor { user_id: user.id }).await?;
    println!("{} now signs in with only the password, and is signed out everywhere.", user.email);
    warn_if_disabled(user.disabled_at);
    Ok(())
}

pub async fn change_email(cx: &Cx, old: &str, new: &str) -> Result<()> {
    let user = find(cx, Some(old.to_owned())).await?;
    let email = clean_email(new)?;
    change(cx, ChangeEmail { user_id: user.id, email: email.clone() }).await?;
    println!("{} now signs in as {email}.", user.email);
    warn_if_disabled(user.disabled_at);
    Ok(())
}

fn warn_if_disabled(disabled_at: Option<i64>) {
    if disabled_at.is_some() {
        println!("This account is switched off, so it still cannot sign in.");
    }
}

async fn find(cx: &Cx, email: Option<String>) -> Result<users::Model> {
    let db = cx.db.read();
    if let Some(email) = email {
        let email = email.trim().to_lowercase();
        let user = users::Entity::find().filter(users::Column::Email.eq(&email)).one(db).await?;
        return user
            .ok_or_else(|| Error::invalid("email", format!("No account has the email {email}.")));
    }
    let mut first = users::Entity::find().limit(2).all(db).await?;
    match (first.pop(), first.is_empty()) {
        (None, _) => Err(Error::conflict("Podnest is not set up yet, so there is no account.")),
        (Some(only), true) => Ok(only),
        (Some(_), false) => {
            let owners = members::Entity::find()
                .filter(members::Column::TeamId.eq(instance_team(db).await?))
                .filter(members::Column::RoleId.eq(ROLE_OWNER))
                .all(db)
                .await?;
            let ids = owners.into_iter().map(|member| member.user_id);
            let owners = users::Entity::find().filter(users::Column::Id.is_in(ids)).all(db).await?;
            let emails: Vec<_> = owners.into_iter().map(|user| user.email).collect();
            let message = format!(
                "There are several accounts, so add an email. The owners of this install are: {}",
                emails.join(", ")
            );
            Err(Error::conflict(message))
        }
    }
}

/// Asks twice and shows nothing. Without a terminal, the password is the first line of the input.
fn ask_password(email: &str) -> Result<Secret> {
    if !stdin().is_terminal() {
        let mut line = String::new();
        stdin().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).into());
    }
    let password = rpassword::prompt_password(format!("New password for {email}: "))?;
    if rpassword::prompt_password("The same again: ")? != password {
        return Err(Error::invalid("password", "The two passwords are not the same."));
    }
    Ok(password.into())
}
