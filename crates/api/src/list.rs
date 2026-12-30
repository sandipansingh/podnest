//! Lists that are read page by page.

use podnest_core::Result;
use podnest_db::sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Select,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

const MOST: u64 = 100;

#[derive(Debug, Serialize, ToSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Pass it as `after` to get the next page. Empty on the last one.
    pub next: Option<String>,
}

/// `?limit=` and `?after=`, which every list takes.
#[derive(Clone, Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PageQuery {
    /// How many at most, up to 100, which is also the default.
    pub limit: Option<u64>,
    /// The `next` of the page before.
    pub after: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    OldestFirst,
    NewestFirst,
}

impl PageQuery {
    /// Reads one page. `show` turns a row into what the API answers, or drops it if the caller may
    /// not see it. Dropped rows do not make the page shorter.
    pub async fn read<E, C, T>(
        &self,
        db: &C,
        rows: Select<E>,
        id: E::Column,
        order: Order,
        id_of: impl Fn(&E::Model) -> String,
        mut show: impl FnMut(E::Model) -> Option<T>,
    ) -> Result<Page<T>>
    where
        E: EntityTrait,
        C: ConnectionTrait,
    {
        let limit = self.limit.unwrap_or(MOST).clamp(1, MOST);
        let mut after = self.after.clone();
        let mut items = Vec::new();
        loop {
            let rows = rows.clone().limit(limit);
            let rows = match order {
                Order::OldestFirst => rows.order_by_asc(id),
                Order::NewestFirst => rows.order_by_desc(id),
            };
            let rows = match (&after, order) {
                (None, _) => rows,
                (Some(after), Order::OldestFirst) => rows.filter(id.gt(after.as_str())),
                (Some(after), Order::NewestFirst) => rows.filter(id.lt(after.as_str())),
            };
            let rows = rows.all(db).await?;
            let last_page = (rows.len() as u64) < limit;
            for row in rows {
                if items.len() as u64 == limit {
                    // There is at least one more row after this page.
                    return Ok(Page { items, next: after });
                }
                after = Some(id_of(&row));
                items.extend(show(row));
            }
            if last_page {
                return Ok(Page { items, next: None });
            }
            if items.len() as u64 == limit {
                return Ok(Page { items, next: after });
            }
        }
    }
}
