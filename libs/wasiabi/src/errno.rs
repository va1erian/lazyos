//! WASI's errno numbers (`errno`, a `u16`), which are not Linux's, and the
//! translation of the Linux personality's errnos (the generic Linux
//! numbering every CPU's Linux shares for these) into them. A WASI call
//! never returns a Linux number.

pub const SUCCESS: u16 = 0;
pub const TOOBIG: u16 = 1;
pub const ACCES: u16 = 2;
pub const ADDRINUSE: u16 = 3;
pub const ADDRNOTAVAIL: u16 = 4;
pub const AFNOSUPPORT: u16 = 5;
pub const AGAIN: u16 = 6;
pub const ALREADY: u16 = 7;
pub const BADF: u16 = 8;
pub const BADMSG: u16 = 9;
pub const BUSY: u16 = 10;
pub const CANCELED: u16 = 11;
pub const CHILD: u16 = 12;
pub const CONNABORTED: u16 = 13;
pub const CONNREFUSED: u16 = 14;
pub const CONNRESET: u16 = 15;
pub const DEADLK: u16 = 16;
pub const DESTADDRREQ: u16 = 17;
pub const DOM: u16 = 18;
pub const DQUOT: u16 = 19;
pub const EXIST: u16 = 20;
pub const FAULT: u16 = 21;
pub const FBIG: u16 = 22;
pub const HOSTUNREACH: u16 = 23;
pub const IDRM: u16 = 24;
pub const ILSEQ: u16 = 25;
pub const INPROGRESS: u16 = 26;
pub const INTR: u16 = 27;
pub const INVAL: u16 = 28;
pub const IO: u16 = 29;
pub const ISCONN: u16 = 30;
pub const ISDIR: u16 = 31;
pub const LOOP: u16 = 32;
pub const MFILE: u16 = 33;
pub const MLINK: u16 = 34;
pub const MSGSIZE: u16 = 35;
pub const MULTIHOP: u16 = 36;
pub const NAMETOOLONG: u16 = 37;
pub const NETDOWN: u16 = 38;
pub const NETRESET: u16 = 39;
pub const NETUNREACH: u16 = 40;
pub const NFILE: u16 = 41;
pub const NOBUFS: u16 = 42;
pub const NODEV: u16 = 43;
pub const NOENT: u16 = 44;
pub const NOEXEC: u16 = 45;
pub const NOLCK: u16 = 46;
pub const NOLINK: u16 = 47;
pub const NOMEM: u16 = 48;
pub const NOMSG: u16 = 49;
pub const NOPROTOOPT: u16 = 50;
pub const NOSPC: u16 = 51;
pub const NOSYS: u16 = 52;
pub const NOTCONN: u16 = 53;
pub const NOTDIR: u16 = 54;
pub const NOTEMPTY: u16 = 55;
pub const NOTRECOVERABLE: u16 = 56;
pub const NOTSOCK: u16 = 57;
pub const NOTSUP: u16 = 58;
pub const NOTTY: u16 = 59;
pub const NXIO: u16 = 60;
pub const OVERFLOW: u16 = 61;
pub const OWNERDEAD: u16 = 62;
pub const PERM: u16 = 63;
pub const PIPE: u16 = 64;
pub const PROTO: u16 = 65;
pub const PROTONOSUPPORT: u16 = 66;
pub const PROTOTYPE: u16 = 67;
pub const RANGE: u16 = 68;
pub const ROFS: u16 = 69;
pub const SPIPE: u16 = 70;
pub const SRCH: u16 = 71;
pub const STALE: u16 = 72;
pub const TIMEDOUT: u16 = 73;
pub const TXTBSY: u16 = 74;
pub const XDEV: u16 = 75;
/// A path that leaves the directory it was named under, or an operation a
/// descriptor's kind cannot do: the capability is missing.
pub const NOTCAPABLE: u16 = 76;

/// Linux errno `linux` (positive) and WASI's number for it. A Linux number
/// with no WASI twin is `IO`, never passed through.
const LINUX: [(u16, u16); 75] = [
    (1, PERM),
    (2, NOENT),
    (3, SRCH),
    (4, INTR),
    (5, IO),
    (6, NXIO),
    (7, TOOBIG),
    (8, NOEXEC),
    (9, BADF),
    (10, CHILD),
    (11, AGAIN),
    (12, NOMEM),
    (13, ACCES),
    (14, FAULT),
    (16, BUSY),
    (17, EXIST),
    (18, XDEV),
    (19, NODEV),
    (20, NOTDIR),
    (21, ISDIR),
    (22, INVAL),
    (23, NFILE),
    (24, MFILE),
    (25, NOTTY),
    (26, TXTBSY),
    (27, FBIG),
    (28, NOSPC),
    (29, SPIPE),
    (30, ROFS),
    (31, MLINK),
    (32, PIPE),
    (33, DOM),
    (34, RANGE),
    (35, DEADLK),
    (36, NAMETOOLONG),
    (37, NOLCK),
    (38, NOSYS),
    (39, NOTEMPTY),
    (40, LOOP),
    (42, NOMSG),
    (43, IDRM),
    (67, NOLINK),
    (71, PROTO),
    (72, MULTIHOP),
    (74, BADMSG),
    (75, OVERFLOW),
    (84, ILSEQ),
    (88, NOTSOCK),
    (89, DESTADDRREQ),
    (90, MSGSIZE),
    (91, PROTOTYPE),
    (92, NOPROTOOPT),
    (93, PROTONOSUPPORT),
    (95, NOTSUP),
    (97, AFNOSUPPORT),
    (98, ADDRINUSE),
    (99, ADDRNOTAVAIL),
    (100, NETDOWN),
    (101, NETUNREACH),
    (102, NETRESET),
    (103, CONNABORTED),
    (104, CONNRESET),
    (105, NOBUFS),
    (106, ISCONN),
    (107, NOTCONN),
    (110, TIMEDOUT),
    (111, CONNREFUSED),
    (113, HOSTUNREACH),
    (114, ALREADY),
    (115, INPROGRESS),
    (116, STALE),
    (122, DQUOT),
    (125, CANCELED),
    (130, OWNERDEAD),
    (131, NOTRECOVERABLE),
];

/// WASI's errno for Linux errno `linux` (positive).
pub fn from_linux(linux: u64) -> u16 {
    LINUX
        .iter()
        .find(|&&(number, _)| u64::from(number) == linux)
        .map_or(IO, |&(_, wasi)| wasi)
}

/// The WASI result of a Linux personality handler's return value `ret`: a
/// value (`Ok`) or WASI's errno for a negative errno (`Err`).
pub fn linux_result(ret: u64) -> Result<u64, u16> {
    let signed = ret as i64;
    // Linux reserves the top 4095 values for errors.
    if (-4095..0).contains(&signed) {
        Err(from_linux(signed.unsigned_abs()))
    } else {
        Ok(ret)
    }
}
