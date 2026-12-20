//! The spy client tables, `spy_clients` and `monitored_channel_spy_clients` (GNUWorld's `spyclients` and
//! `monitored_channel_spyclients`): their rows, read with the spam tables in GNUWorld's orders (`dronescan.cc`
//! 2703-2725 by id; 2776-2797 by channel, then spy client), and the SPAM commands' writes to them (GNUWorld's
//! `sqlSpyClient` `insert`, `commit` and `remove`, and the INSERT and DELETE of `SPAMCommand.cc` 2272-2316).
//!
//! As the other writes (`spam_write`), each changes the database first and the cache only once the database
//! accepted it.

use super::spam_write::put_by_id;
use super::{Result, Store, StoreError};

macro_rules! spy_cols {
    () => {
        "id, nick, ident, host, ip, realname, account, account_id, modes, enabled"
    };
}

/// A row of `spy_clients` (GNUWorld's `sqlSpyClient`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SpyClient {
    /// Row id.
    pub id: i32,
    /// The nick it is introduced with (unique in any case).
    pub nick: String,
    /// Its ident (GNUWorld's `username`).
    pub ident: String,
    /// Its host (GNUWorld's `hostname`).
    pub host: String,
    /// The address it shows, as written.
    pub ip: String,
    /// Its real name.
    pub realname: String,
    /// The account it is logged in to when introduced; `None` or empty: none.
    pub account: Option<String>,
    /// The account's ID, stored as GNUWorld stores it.
    pub account_id: i64,
    /// Its user modes (GNUWorld's default `+i`).
    pub modes: String,
    /// Whether it is introduced.
    pub enabled: bool,
}

impl SpyClient {
    /// The account, when it has one (GNUWorld's `getAccount().empty()` is none).
    pub fn account(&self) -> Option<&str> {
        self.account.as_deref().filter(|a| !a.is_empty())
    }
}

/// A row of `monitored_channel_spy_clients`: a spy client dedicated to a monitored channel.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ChannelSpy {
    /// The monitored channel.
    pub channel_id: i32,
    /// The spy client.
    pub spy_client_id: i32,
}

/// Puts `row` after the other rows of its channel (GNUWorld's `push_back`, `SPAMCommand.cc` 2280).
fn put_after_channel(rows: &mut Vec<ChannelSpy>, row: ChannelSpy) {
    let at = rows.partition_point(|r| r.channel_id <= row.channel_id);
    rows.insert(at, row);
}

impl Store {
    /// Adds the spy client `spy` (its id is ignored), by `by`; the row as stored. A taken nick (any case) is `Exists`.
    pub async fn insert_spy(&mut self, spy: &SpyClient, by: &str) -> Result<SpyClient> {
        super::limits::spy(spy)?;
        let row: SpyClient = sqlx::query_as(concat!(
            "INSERT INTO dronescan.spy_clients (nick, ident, host, ip, realname, account, account_id, modes, enabled, \
             created_by, modified_by) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10) RETURNING ",
            spy_cols!()
        ))
        .bind(&spy.nick)
        .bind(&spy.ident)
        .bind(&spy.host)
        .bind(&spy.ip)
        .bind(&spy.realname)
        .bind(spy.account())
        .bind(spy.account_id)
        .bind(&spy.modes)
        .bind(spy.enabled)
        .bind(by)
        .fetch_one(&self.pool)
        .await?;
        put_by_id(&mut self.cache.spam.spy_clients, row.clone(), |s| s.id);
        Ok(row)
    }

    /// Writes `spy` whole over the row with its id, by `by` (GNUWorld's `sqlSpyClient::commit`). A taken nick is
    /// `Exists`.
    pub async fn update_spy(&mut self, spy: &SpyClient, by: &str) -> Result<()> {
        super::limits::spy(spy)?;
        let row: SpyClient = sqlx::query_as(concat!(
            "UPDATE dronescan.spy_clients SET nick = $2, ident = $3, host = $4, ip = $5, realname = $6, account = $7, \
             account_id = $8, modes = $9, enabled = $10, modified_by = $11, modified_at = now() WHERE id = $1 \
             RETURNING ",
            spy_cols!()
        ))
        .bind(spy.id)
        .bind(&spy.nick)
        .bind(&spy.ident)
        .bind(&spy.host)
        .bind(&spy.ip)
        .bind(&spy.realname)
        .bind(spy.account())
        .bind(spy.account_id)
        .bind(&spy.modes)
        .bind(spy.enabled)
        .bind(by)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        put_by_id(&mut self.cache.spam.spy_clients, row, |s| s.id);
        Ok(())
    }

    /// Deletes the spy client `id`, and with it (the database cascades) the channels it is dedicated to.
    pub async fn delete_spy(&mut self, id: i32) -> Result<()> {
        let done = sqlx::query("DELETE FROM dronescan.spy_clients WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        self.cache.spam.spy_clients.retain(|s| s.id != id);
        self.cache
            .spam
            .channel_spies
            .retain(|c| c.spy_client_id != id);
        Ok(())
    }

    /// Dedicates the spy client `spy_id` to the monitored channel `channel_id`, after its others. A pair already there
    /// is `Exists`.
    pub async fn add_channel_spy(&mut self, channel_id: i32, spy_id: i32) -> Result<()> {
        sqlx::query(
            "INSERT INTO dronescan.monitored_channel_spy_clients (channel_id, spy_client_id) VALUES ($1, $2)",
        )
        .bind(channel_id)
        .bind(spy_id)
        .execute(&self.pool)
        .await?;
        put_after_channel(
            &mut self.cache.spam.channel_spies,
            ChannelSpy {
                channel_id,
                spy_client_id: spy_id,
            },
        );
        Ok(())
    }

    /// Ends the dedication of the spy client `spy_id` to the monitored channel `channel_id`; whether it was there.
    pub async fn remove_channel_spy(&mut self, channel_id: i32, spy_id: i32) -> Result<bool> {
        let done = sqlx::query(
            "DELETE FROM dronescan.monitored_channel_spy_clients WHERE channel_id = $1 AND spy_client_id = $2",
        )
        .bind(channel_id)
        .bind(spy_id)
        .execute(&self.pool)
        .await?;
        let rows = &mut self.cache.spam.channel_spies;
        let before = rows.len();
        rows.retain(|c| !(c.channel_id == channel_id && c.spy_client_id == spy_id));
        Ok(done.rows_affected() > 0 || rows.len() < before)
    }
}
