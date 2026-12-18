//! Reading GNUWorld's rows. Its tables were created without quoted names, so tables and columns are lower case.

use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool};

use super::{Context, ImportError};

#[derive(sqlx::FromRow)]
pub(super) struct SrcOper {
    pub(super) user_id: i32,
    pub(super) user_name: String,
    pub(super) account: Option<String>,
    /// GNUWorld's stored account ID (`accountts`, ircu2's `acc_id`); 0 for none.
    pub(super) accountts: i32,
    pub(super) access: i32,
    pub(super) saccess: i32,
    pub(super) server: String,
    pub(super) issuspended: bool,
    pub(super) suspend_expires: Option<i32>,
    pub(super) suspend_level: Option<i32>,
    pub(super) suspended_by: Option<String>,
    pub(super) suspend_reason: Option<String>,
    pub(super) isuhs: bool,
    pub(super) isoper: bool,
    pub(super) isadmin: bool,
    pub(super) issmt: bool,
    pub(super) iscoder: bool,
    pub(super) getlogs: bool,
    pub(super) needop: bool,
    pub(super) autoop: bool,
    pub(super) email: Option<String>,
    pub(super) last_updated_by: Option<String>,
    pub(super) last_updated: i32,
    pub(super) notice: bool,
    pub(super) is_deleted: bool,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcGline {
    pub(super) host: String,
    pub(super) addedby: String,
    pub(super) addedon: i32,
    pub(super) expiresat: i32,
    pub(super) lastupdated: i32,
    pub(super) reason: Option<String>,
    pub(super) trackingid: Option<String>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcServer {
    pub(super) name: String,
    pub(super) lastconnected: i32,
    pub(super) splitedon: i32,
    pub(super) addedon: i32,
    pub(super) reportmissing: bool,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcCommand {
    pub(super) realname: String,
    pub(super) name: String,
    pub(super) isdisabled: bool,
    pub(super) needop: bool,
    pub(super) nolog: bool,
    pub(super) minlevel: i32,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcMisc {
    pub(super) varname: String,
    pub(super) value1: Option<i32>,
    pub(super) value2: Option<i32>,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcBadChannel {
    pub(super) name: String,
    pub(super) reason: String,
    pub(super) addedby: String,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcIsp {
    pub(super) id: i32,
    pub(super) name: String,
    pub(super) email: String,
    pub(super) clonecidr: i32,
    pub(super) maxlimit: i32,
    pub(super) maxidentlimit: i32,
    pub(super) forcecount: i32,
    pub(super) glunidented: i32,
    pub(super) active: i32,
    pub(super) nogline: i32,
    pub(super) isgroup: i32,
    pub(super) addedby: String,
    pub(super) addedon: i32,
    pub(super) lastmodby: String,
    pub(super) lastmodon: i32,
}

#[derive(sqlx::FromRow)]
pub(super) struct SrcNetblock {
    pub(super) ispid: i32,
    pub(super) cidr: String,
    pub(super) addedby: String,
    pub(super) addedon: i32,
}

/// Everything read from the source.
pub(super) struct Source {
    pub(super) opers: Vec<SrcOper>,
    pub(super) glines: Vec<SrcGline>,
    pub(super) servers: Vec<SrcServer>,
    pub(super) commands: Vec<SrcCommand>,
    pub(super) misc: Vec<SrcMisc>,
    pub(super) bad_channels: Vec<SrcBadChannel>,
    pub(super) isps: Vec<SrcIsp>,
    pub(super) netblocks: Vec<SrcNetblock>,
}

/// Reads GNUWorld's tables in one read-only, repeatable-read transaction, so they are one consistent snapshot even
/// while GNUWorld keeps writing to them.
pub(super) async fn read_source(src: &PgPool) -> Result<Source, ImportError> {
    let mut tx = src
        .begin()
        .await
        .context(|| "starting the source transaction".to_owned())?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .context(|| "making the source transaction read-only".to_owned())?;
    let source = Source {
        opers: fetch(
            &mut tx,
            "opers",
            "SELECT user_id, user_name, account, accountts, access, saccess, server, issuspended, suspend_expires, \
             suspend_level, suspended_by, suspend_reason, isuhs, isoper, isadmin, issmt, iscoder, getlogs, needop, \
             autoop, email, last_updated_by, last_updated, notice, is_deleted FROM opers ORDER BY user_id",
        )
        .await?,
        glines: fetch(
            &mut tx,
            "glines",
            "SELECT host, addedby, addedon, expiresat, lastupdated, reason, trackingid FROM glines ORDER BY id",
        )
        .await?,
        servers: fetch(
            &mut tx,
            "servers",
            "SELECT name, lastconnected, splitedon, addedon, reportmissing FROM servers ORDER BY name COLLATE \"C\"",
        )
        .await?,
        commands: fetch(
            &mut tx,
            "commands",
            "SELECT realname, name, isdisabled, needop, nolog, minlevel FROM commands ORDER BY realname",
        )
        .await?,
        misc: fetch(
            &mut tx,
            "misc",
            "SELECT varname, value1, value2 FROM misc ORDER BY varname",
        )
        .await?,
        bad_channels: fetch(
            &mut tx,
            "badchannels",
            "SELECT name, reason, addedby FROM badchannels ORDER BY name COLLATE \"C\"",
        )
        .await?,
        isps: fetch(
            &mut tx,
            "iplisps",
            "SELECT id, name, email, clonecidr, maxlimit, maxidentlimit, forcecount, glunidented, active, nogline, \
             isgroup, addedby, addedon, lastmodby, lastmodon FROM iplisps ORDER BY id",
        )
        .await?,
        netblocks: fetch(
            &mut tx,
            "iplnetblocks",
            "SELECT ispid, cidr, addedby, addedon FROM iplnetblocks ORDER BY ispid, cidr",
        )
        .await?,
    };
    // Nothing was written; ending the transaction either way releases the snapshot.
    tx.rollback()
        .await
        .context(|| "ending the source transaction".to_owned())?;
    Ok(source)
}

/// All rows of the source table `table` that `sql` selects.
async fn fetch<T>(
    conn: &mut PgConnection,
    table: &str,
    sql: &'static str,
) -> Result<Vec<T>, ImportError>
where
    T: for<'r> sqlx::FromRow<'r, PgRow> + Send + Unpin,
{
    sqlx::query_as(sql)
        .fetch_all(conn)
        .await
        .context(|| format!("reading the source table {table}"))
}
