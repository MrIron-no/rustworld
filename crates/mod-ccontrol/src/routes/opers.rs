//! `GET /opers`: the opers as JSON.

use serde_json::{Value, json};

use crate::access::Level;
use crate::store::Oper;

/// An oper; its email address only when `email` is set (a write token asks).
pub(super) fn oper_json(o: &Oper, email: bool) -> Value {
    let suspended = o.suspended_until.map(|until| {
        json!({
            "until": until,
            "level": o.suspend_level,
            "by": o.suspended_by,
            "reason": o.suspend_reason,
        })
    });
    let mut oper = json!({
        "account": o.account,
        "account_id": o.account_id,
        "level": o.level,
        "level_name": Level::from_i16(o.level).map(Level::name),
        "server": o.server,
        "flags": {
            "need_op": o.need_op,
            "auto_op": o.auto_op,
            "get_logs": o.get_logs,
            "use_notice": o.use_notice,
        },
        "suspended": suspended,
        "created_at": o.created_at,
        "updated_at": o.updated_at,
        "updated_by": o.updated_by,
    });
    if email {
        oper["email"] = json!(o.email);
    }
    oper
}
