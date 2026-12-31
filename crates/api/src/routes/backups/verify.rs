use axum::http::Method;

use crate::{
    Routes,
    later::{self, Id},
};

pub fn add(routes: Routes) -> Routes {
    routes.planned([later::act::<Id>(
        Method::POST,
        "/backups/{id}/verify",
        "Check a backup by restoring a copy",
    )])
}
