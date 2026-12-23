//! The tables without changes of their own kind: IP restrictions, noreg, the whitelist and G-lines.

use super::names::{claim, plain_change, release};
use super::records::{Gline, IpRestrict, NoReg, Whitelist};
use super::{Cache, CacheChange, RowChange, Table};

impl Cache {
    pub(super) fn put_ip_restrict(&mut self, r: IpRestrict) -> Vec<CacheChange> {
        let (user_id, id) = (r.user_id, r.id);
        let old = self.ip_restrict.insert((user_id, id), r.clone());
        if old.as_ref() == Some(&r) {
            return Vec::new();
        }
        vec![CacheChange::IpRestrict {
            user_id,
            id,
            change: plain_change(old.is_some(), true).unwrap_or(RowChange::Changed),
        }]
    }

    pub(super) fn remove_ip_restrict(&mut self, user_id: i32, id: i32) -> Vec<CacheChange> {
        match self.ip_restrict.remove(&(user_id, id)) {
            Some(_) => vec![CacheChange::IpRestrict {
                user_id,
                id,
                change: RowChange::Removed,
            }],
            None => Vec::new(),
        }
    }

    pub(super) fn put_noreg(&mut self, n: NoReg) -> Vec<CacheChange> {
        let id = n.id;
        let old = self.noreg.insert(id, n.clone());
        if old.as_ref() == Some(&n) {
            return Vec::new();
        }
        vec![CacheChange::NoReg {
            id,
            change: plain_change(old.is_some(), true).unwrap_or(RowChange::Changed),
        }]
    }

    pub(super) fn remove_noreg(&mut self, id: i32) -> Vec<CacheChange> {
        match self.noreg.remove(&id) {
            Some(_) => vec![CacheChange::NoReg {
                id,
                change: RowChange::Removed,
            }],
            None => Vec::new(),
        }
    }

    pub(super) fn put_whitelist(&mut self, w: Whitelist) -> Vec<CacheChange> {
        let id = w.id;
        let ip = w.ip.clone();
        let mut out = Vec::new();
        match self.whitelist.insert(id, w.clone()) {
            Some(old) if old == w => return out,
            Some(old) => {
                if old.ip != ip {
                    let others = self
                        .whitelist
                        .values()
                        .filter(|o| o.ip == old.ip)
                        .map(|o| o.id);
                    release(&mut self.whitelist_ips, &old.ip, id, others);
                }
                out.push(CacheChange::Whitelist {
                    id,
                    change: RowChange::Changed,
                });
            }
            None => out.push(CacheChange::Whitelist {
                id,
                change: RowChange::Added,
            }),
        }
        out.extend(claim(&mut self.whitelist_ips, Table::Whitelist, ip, id));
        out
    }

    pub(super) fn remove_whitelist(&mut self, id: i32) -> Vec<CacheChange> {
        let Some(old) = self.whitelist.remove(&id) else {
            return Vec::new();
        };
        let others = self
            .whitelist
            .values()
            .filter(|o| o.ip == old.ip)
            .map(|o| o.id);
        release(&mut self.whitelist_ips, &old.ip, id, others);
        vec![CacheChange::Whitelist {
            id,
            change: RowChange::Removed,
        }]
    }

    pub(super) fn put_gline(&mut self, g: Gline) -> Vec<CacheChange> {
        let id = g.id;
        let host = g.host.clone();
        let mut out = Vec::new();
        match self.glines.insert(id, g.clone()) {
            Some(old) if old == g => return out,
            Some(old) => {
                if old.host != host {
                    let others = self
                        .glines
                        .values()
                        .filter(|o| o.host == old.host)
                        .map(|o| o.id);
                    release(&mut self.gline_hosts, &old.host, id, others);
                }
                out.push(CacheChange::Gline {
                    id,
                    change: RowChange::Changed,
                });
            }
            None => out.push(CacheChange::Gline {
                id,
                change: RowChange::Added,
            }),
        }
        out.extend(claim(&mut self.gline_hosts, Table::Glines, host, id));
        out
    }

    pub(super) fn remove_gline(&mut self, id: i32) -> Vec<CacheChange> {
        let Some(old) = self.glines.remove(&id) else {
            return Vec::new();
        };
        let others = self
            .glines
            .values()
            .filter(|o| o.host == old.host)
            .map(|o| o.id);
        release(&mut self.gline_hosts, &old.host, id, others);
        vec![CacheChange::Gline {
            id,
            change: RowChange::Removed,
        }]
    }
}
