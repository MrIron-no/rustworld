//! GNUWorld's two command masks and the per-oper rights overrides they become.

use crate::access::{Level, command_info};

/// Which of GNUWorld's two command masks (`opers.access` and `opers.saccess`) a right is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mask {
    Access,
    SAccess,
}

use Mask::{Access, SAccess};

/// Every command and the GNUWorld mask bit that holds its right.
///
/// GNUWorld keeps an oper's rights in two 32-bit masks. Each command is registered with one flag value and a choice
/// of mask, and an oper may run it when that bit is set in that mask. The values here are GNUWorld's flag constants
/// with the mask each command is registered against. Some commands share a bit, so they move together: GCHAN and
/// REMGCHAN, SAY and DO, LIST and LISTUSERS. GNUWorld registers TOPIC and REOP against the `access` mask with flag
/// values meant for `saccess`; in `access` those bits are CLEARCHAN's and TRANSLATE's, so that is what an oper's
/// TOPIC and REOP rights actually followed there, and what is read here.
const RIGHT_BITS: &[(&str, Mask, u32)] = &[
    ("HELP", Access, 0x02),
    ("MODE", Access, 0x10),
    ("OP", Access, 0x20),
    ("DEOP", Access, 0x40),
    ("MODERATE", Access, 0x80),
    ("UNMODERATE", Access, 0x100),
    ("INVITE", Access, 0x200),
    ("JUPE", Access, 0x400),
    ("GLINE", Access, 0x800),
    ("SCANGLINE", Access, 0x1000),
    ("REMGLINE", Access, 0x2000),
    ("CHANINFO", Access, 0x2_0000),
    ("WHOIS", Access, 0x4_0000),
    ("ADDUSER", Access, 0x8_0000),
    ("REMUSER", Access, 0x10_0000),
    ("MODUSER", Access, 0x20_0000),
    ("REOP", Access, 0x40_0000),
    ("KICK", Access, 0x80_0000),
    ("ADDCOMMAND", Access, 0x100_0000),
    ("REMCOMMAND", Access, 0x200_0000),
    ("SUSPEND", Access, 0x400_0000),
    ("UNSUSPEND", Access, 0x800_0000),
    ("CLEARCHAN", Access, 0x1000_0000),
    ("TOPIC", Access, 0x1000_0000),
    ("ADDSERVER", Access, 0x4000_0000),
    ("REMSERVER", SAccess, 0x02),
    ("CHECKNET", SAccess, 0x04),
    ("LASTCOM", SAccess, 0x08),
    ("FORCEGLINE", SAccess, 0x10),
    ("LISTIGNORES", SAccess, 0x40),
    ("REMIGNORE", SAccess, 0x80),
    ("LIST", SAccess, 0x100),
    ("LISTUSERS", SAccess, 0x100),
    ("COMMANDS", SAccess, 0x200),
    ("GCHAN", SAccess, 0x800),
    ("REMGCHAN", SAccess, 0x800),
    ("USERINFO", SAccess, 0x2000),
    ("STATUS", SAccess, 0x4000),
    ("SHUTDOWN", SAccess, 0x8000),
    ("SCAN", SAccess, 0x1_0000),
    ("LEARNNET", SAccess, 0x2_0000),
    ("MAXUSERS", SAccess, 0x4_0000),
    ("CONFIG", SAccess, 0x8_0000),
    ("SAY", SAccess, 0x10_0000),
    ("DO", SAccess, 0x10_0000),
    ("NOMODE", SAccess, 0x20_0000),
    ("SGLINE", SAccess, 0x80_0000),
    ("REMSGLINE", SAccess, 0x100_0000),
    ("UNJUPE", SAccess, 0x200_0000),
    ("SCHANGLINE", SAccess, 0x400_0000),
    ("FORCECHANGLINE", SAccess, 0x800_0000),
    ("ANNOUNCE", SAccess, 0x2000_0000),
    ("LIMITS", SAccess, 0x4000_0000),
];

/// The per-oper overrides that reproduce GNUWorld's masks on top of `level`: `(command, true)` for a right the masks
/// hold that the level does not grant by default, `(command, false)` for one the level grants that the masks do not
/// hold. Rights that agree with the level need no row.
pub fn right_overrides(level: Level, access: u32, saccess: u32) -> Vec<(&'static str, bool)> {
    RIGHT_BITS
        .iter()
        .filter_map(|&(name, mask, bit)| {
            let info = command_info(name)?;
            let held = match mask {
                Access => access & bit != 0,
                SAccess => saccess & bit != 0,
            };
            (held != (level >= info.level)).then_some((info.name, held))
        })
        .collect()
}

/// GNUWorld's default masks per level, as (`access`, `saccess`) pairs named `<LEVEL>` and `S<LEVEL>`.
#[cfg(test)]
pub(super) mod default_masks {
    // GNUWorld's default masks per level.
    pub(crate) const UHS: u32 = 0x08 | 0x02 | 0x04;
    pub(crate) const SUHS: u32 = 0x2000_0000;
    pub(crate) const OPER: u32 = UHS
        | 0x10
        | 0x20
        | 0x40
        | 0x80
        | 0x100
        | 0x200
        | 0x800
        | 0x1000
        | 0x2000
        | 0x10000
        | 0x20000
        | 0x40000
        | 0x400000
        | 0x800000
        | 0x1000_0000
        | 0x2000_0000
        | 0x200000;
    pub(crate) const SOPER: u32 = 0x4
        | 0x40
        | 0x100
        | 0x400
        | 0x2000
        | 0x10000
        | 0x40000
        | 0x8
        | 0x400000
        | 0x2000000
        | 0x2000_0000
        | 0x1000_0000;
    pub(crate) const ADMIN: u32 = OPER
        | 0x400
        | 0x4000
        | 0x8000
        | 0x80000
        | 0x100000
        | 0x1000000
        | 0x2000000
        | 0x4000000
        | 0x8000000;
    pub(crate) const SADMIN: u32 = SOPER | 0x10 | 0x80 | 0x8000000;
    pub(crate) const SMT: u32 = ADMIN | 0x4000_0000;
    pub(crate) const SSMT: u32 = SADMIN | 0x2 | 0x20000 | 0x200000;
    pub(crate) const CODER: u32 = SMT;
    pub(crate) const SCODER: u32 = SSMT
        | 0x200
        | 0x800
        | 0x1000
        | 0x4000
        | 0x8000
        | 0x80000
        | 0x100000
        | 0x800000
        | 0x1000000
        | 0x4000000
        | 0x4000_0000;
}

#[cfg(test)]
mod tests {
    use super::default_masks::*;
    use super::*;

    /// Every right has one bit; LASTCOMM checks LASTCOM's, as in GNUWorld.
    #[test]
    fn every_right_has_a_bit() {
        let rights: std::collections::BTreeSet<&str> = crate::access::COMMANDS
            .iter()
            .map(crate::access::right_name)
            .collect();
        for right in &rights {
            let n = RIGHT_BITS
                .iter()
                .filter(|(name, _, _)| name == right)
                .count();
            assert_eq!(n, 1, "{right}");
        }
        assert_eq!(RIGHT_BITS.len(), rights.len());
        assert!(!rights.contains("LASTCOMM"));
    }

    #[test]
    fn default_masks_need_no_overrides() {
        for (level, access, saccess) in [
            (Level::Uhs, UHS, SUHS),
            (Level::Oper, OPER, SOPER),
            (Level::Admin, ADMIN, SADMIN),
            (Level::Smt, SMT, SSMT),
            (Level::Coder, CODER, SCODER),
        ] {
            assert_eq!(right_overrides(level, access, saccess), vec![], "{level}");
        }
    }

    #[test]
    fn masks_differing_from_the_level_become_overrides() {
        // An OPER without KICK (access) and with CONFIG (saccess).
        let got = right_overrides(Level::Oper, OPER & !0x800000, SOPER | 0x80000);
        assert_eq!(got, vec![("KICK", false), ("CONFIG", true)]);
        // A bit shared by two commands moves both: GCHAN and REMGCHAN, SAY and DO.
        let got = right_overrides(Level::Admin, ADMIN, SADMIN | 0x800 | 0x100000);
        assert_eq!(
            got,
            vec![
                ("GCHAN", true),
                ("REMGCHAN", true),
                ("SAY", true),
                ("DO", true)
            ]
        );
        // An empty mask takes every right of the level away.
        let got = right_overrides(Level::Uhs, 0, 0);
        assert_eq!(got, vec![("HELP", false), ("ANNOUNCE", false)]);
    }
}
