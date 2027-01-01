//! `os.lazy.vfs.v1` (`ipc::kernel_services::vfs::fifo`): the same FIFOs
//! through Messenger, as the caller and in the caller's descriptor table.

use super::*;
use crate::ipc::pipe::PIPE_BUF;
use crate::tests::vfs_client::{code, with_services};
use messenger_generated::os_lazy_vfs_v1 as wire;

const READ: u32 = wire::FIFO_ACCESS_READ;
const WRITE: u32 = wire::FIFO_ACCESS_WRITE;
const BOTH: u32 = wire::FIFO_ACCESS_BOTH;

/// A FIFO made and used through Messenger is the Linux calls' FIFO.
pub fn methods() -> Result<(), String> {
    let data = Data::new(0)?;
    with_services(|client| {
        let say = |error: libmessenger::client::CallError| String::from(error.message());
        for base in BASES {
            let path = format!("{base}/p");
            client.make_fifo(&path, 0o640).map_err(say)?;
            let node = client.stat(&path, false).map_err(say)?;
            check!(
                node.kind == wire::NODE_KIND_FIFO && node.mode == 0o640,
                "{base}: {node:?}"
            );
            make("p", &format!("{base}/l"))?;
            let reader = client.open_fifo(&format!("{base}/l"), READ).map_err(say)?;
            let writer = client.open_fifo(&path, WRITE).map_err(say)?;
            check!(
                code(client.read_fifo(reader, 8)) == EAGAIN,
                "{base}: a read waited or ended"
            );
            client.write_fifo(writer, b"first").map_err(say)?;
            let got = client.read_fifo(reader, 3).map_err(say)?;
            check!(got == b"fir", "{base}: {got:?}");
            // A Linux program at the other side.
            let linux = end(&path, O_WRONLY)?;
            check!(write(linux, b"+linux") == 6, "{base}: write");
            let got = client.read_fifo(reader, u32::MAX).map_err(say)?;
            check!(got == b"st+linux", "{base}: {got:?}");
            close(linux);
            // Whole or not at all, and never more than goes in whole.
            let record = vec![5u8; PIPE_BUF];
            let mut sent = 0;
            while code(client.write_fifo(writer, &record)) == 0 {
                sent += 1;
            }
            check!(sent == crate::ipc::pipe::CAPACITY / PIPE_BUF, "{sent}");
            check!(
                code(client.write_fifo(writer, b"x")) == EAGAIN,
                "{base}: a full FIFO"
            );
            client.close_fifo(writer).map_err(say)?;
            for _ in 0..sent {
                let got = client.read_fifo(reader, PIPE_BUF as u32).map_err(say)?;
                check!(got == record, "{base}: {} bytes", got.len());
            }
            let got = client.read_fifo(reader, 8).map_err(say)?;
            check!(got.is_empty(), "{base}: no end after the last writer");
            client.close_fifo(reader).map_err(say)?;
            unlink(&format!("{base}/l"))?;
            unlink(&path)?;
        }
        Ok(())
    })?;
    nothing_open()?;
    data.check_clean()
}

pub fn refusals() -> Result<(), String> {
    const EMSGSIZE: u64 = 90;
    let data = Data::new(0)?;
    with_services(|client| {
        fifo("/tmp/p")?;
        put("/tmp/f", b"f")?;
        // A descriptor of another kind is none of the service's business.
        let file = end("/tmp/f", O_RDWR)? as u32;
        let own = client
            .open_fifo("/tmp/p", BOTH)
            .map_err(|e| format!("{e:?}"))?;
        let reader = client
            .open_fifo("/tmp/p", READ)
            .map_err(|e| format!("{e:?}"))?;
        let cases = [
            (
                "make: taken",
                code(client.make_fifo("/tmp/p", 0o600)),
                EEXIST,
            ),
            ("make: relative", code(client.make_fifo("p", 0o600)), EINVAL),
            (
                "make: mode",
                code(client.make_fifo("/tmp/q", 0o10600)),
                EINVAL,
            ),
            (
                "make: slash",
                code(client.make_fifo("/tmp/q/", 0o600)),
                ENOENT,
            ),
            (
                "open: a file",
                code(client.open_fifo("/tmp/f", READ)),
                EINVAL,
            ),
            (
                "open: missing",
                code(client.open_fifo("/tmp/q", READ)),
                ENOENT,
            ),
            ("open: access", code(client.open_fifo("/tmp/p", 9)), EINVAL),
            ("read: a file", code(client.read_fifo(file, 8)), EBADF),
            ("write: a file", code(client.write_fifo(file, b"x")), EBADF),
            ("close: a file", code(client.close_fifo(file)), EBADF),
            ("read: no such", code(client.read_fifo(u32::MAX, 8)), EBADF),
            ("read: nothing", code(client.read_fifo(own, 0)), EINVAL),
            (
                "write: its end",
                code(client.write_fifo(reader, b"x")),
                EBADF,
            ),
            (
                "write: too long",
                code(client.write_fifo(own, &vec![0; PIPE_BUF + 1])),
                EMSGSIZE,
            ),
        ];
        for (what, got, want) in cases {
            check!(got == want, "{what} gave {got}, not {want}");
        }
        check!(slurp("/tmp/f")? == b"f", "the file changed");
        for fd in [own, reader] {
            check!(code(client.close_fifo(fd)) == 0, "close");
            check!(code(client.close_fifo(fd)) == EBADF, "closed twice");
        }
        check!(
            code(client.open_fifo("/tmp/p", WRITE)) == ENXIO,
            "nobody reads"
        );
        let (reader, writer) = both("/tmp/p")?;
        close(reader);
        check!(
            code(client.write_fifo(writer as u32, b"x")) == EPIPE,
            "a write nobody can read"
        );
        close(writer);
        close(u64::from(file));
        unlink("/tmp/p")?;
        unlink("/tmp/f")
    })?;
    nothing_open()?;
    data.check_clean()
}

/// Rights are those of whoever calls; the descriptor is not inherited.
pub fn as_its_caller() -> Result<(), String> {
    const F_GETFD: u64 = 1;
    let data = Data::new(0)?;
    with_services(|client| {
        for base in BASES {
            let path = format!("{base}/p");
            check!(code(client.make_fifo(&path, 0o600)) == 0, "make");
            let fd = client
                .open_fifo(&path, BOTH)
                .map_err(|e| format!("{e:?}"))?;
            let flags = syscall(SYS_FCNTL, u64::from(fd), F_GETFD, 0, 0);
            check!(flags == 1, "{base}: inherited over exec: {flags:#x}");
            as_user(attrs::BOB);
            for access in [READ, WRITE, BOTH] {
                let got = code(client.open_fifo(&path, access));
                check!(got == EACCES, "{base}: bob's open gave {got}");
            }
            let got = code(client.make_fifo(&format!("{base}/q"), 0o600));
            check!(got == EACCES, "{base}: bob made one: {got}");
            as_user(Cred::ROOT);
            check!(code(client.close_fifo(fd)) == 0, "close");
            unlink(&path)?;
        }
        Ok(())
    })?;
    nothing_open()?;
    data.check_clean()
}
