// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

const FD_SPACE: usize = 64;

fn check(n: isize) -> io::Result<usize> {
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

pub fn send(
    sock: BorrowedFd<'_>,
    parts: &[IoSlice<'_>],
    pass: Option<BorrowedFd<'_>>,
) -> io::Result<usize> {
    let mut space = [0u8; FD_SPACE];
    // SAFETY: msghdr is plain data, all-zero is its empty value.
    let mut msg: libc::msghdr = unsafe { zeroed() };
    msg.msg_iov = parts.as_ptr() as *mut libc::iovec;
    msg.msg_iovlen = parts.len() as _;
    if let Some(fd) = pass {
        let raw: RawFd = fd.as_raw_fd();
        // SAFETY: CMSG_SPACE only computes a size.
        let len = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as _) } as usize;
        msg.msg_control = space.as_mut_ptr().cast();
        msg.msg_controllen = len as _;
        // SAFETY: msg_control points at `space`, which holds at least one cmsghdr plus one fd.
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as _) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>(), raw);
        }
    }
    loop {
        // SAFETY: sock is open, msg points at live iovecs and control space for the call.
        let n = unsafe { libc::sendmsg(sock.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) };
        match check(n as isize) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

pub fn recv(
    sock: BorrowedFd<'_>,
    parts: &mut [IoSliceMut<'_>],
) -> io::Result<(usize, Option<OwnedFd>)> {
    let mut space = [0u8; FD_SPACE];
    // SAFETY: msghdr is plain data, all-zero is its empty value.
    let mut msg: libc::msghdr = unsafe { zeroed() };
    msg.msg_iov = parts.as_mut_ptr().cast();
    msg.msg_iovlen = parts.len() as _;
    msg.msg_control = space.as_mut_ptr().cast();
    msg.msg_controllen = space.len() as _;
    let n = loop {
        // SAFETY: sock is open, msg points at live iovecs and control space for the call.
        let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
        match check(n as isize) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => break other?,
        }
    };
    let mut passed = None;
    // SAFETY: recvmsg filled msg_control and msg_controllen, the CMSG walk stays inside them.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let raw = std::ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>());
                let fd = OwnedFd::from_raw_fd(raw);
                if passed.is_none() {
                    passed = Some(fd);
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    Ok((n, passed))
}

#[cfg(any(feature = "host", test))]
pub fn pair(kind: libc::c_int) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    // SAFETY: fds is a writable array of two ints, as socketpair expects.
    let rc = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            kind | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: socketpair returned two fresh fds that nothing else owns.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

pub fn set_nonblocking(fd: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: fd is open for the call.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is open for the call.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(feature = "host")]
pub fn set_buffers(fd: BorrowedFd<'_>, bytes: usize) {
    let value = bytes as libc::c_int;
    for name in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
        // SAFETY: fd is open and value is a c_int of the given size.
        unsafe {
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                name,
                (&raw const value).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
}

#[cfg(feature = "host")]
pub fn shutdown_write(fd: BorrowedFd<'_>) {
    // SAFETY: fd is open for the call.
    unsafe { libc::shutdown(fd.as_raw_fd(), libc::SHUT_WR) };
}

pub fn wait(fds: &[BorrowedFd<'_>], timeout: Option<std::time::Duration>) -> io::Result<Vec<bool>> {
    let mut pfds: Vec<libc::pollfd> = fds
        .iter()
        .map(|fd| libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let ms = timeout.map_or(-1, |t| {
        t.as_micros().div_ceil(1000).min(i32::MAX as u128) as libc::c_int
    });
    loop {
        // SAFETY: pfds is a live array of pollfd for open fds.
        let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, ms) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        return Ok(pfds.iter().map(|p| p.revents != 0).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    #[test]
    fn a_wait_below_a_millisecond_still_sleeps() {
        let (a, _b) = pair(libc::SOCK_STREAM).unwrap();
        let started = std::time::Instant::now();
        let ready = wait(&[a.as_fd()], Some(std::time::Duration::from_micros(300))).unwrap();
        assert_eq!(ready, vec![false]);
        assert!(started.elapsed() >= std::time::Duration::from_micros(300));
    }

    #[test]
    fn an_fd_travels_with_its_bytes() {
        let (a, b) = pair(libc::SOCK_STREAM).unwrap();
        let (x, y) = pair(libc::SOCK_STREAM).unwrap();
        send(
            a.as_fd(),
            &[IoSlice::new(b"he"), IoSlice::new(b"llo")],
            Some(x.as_fd()),
        )
        .unwrap();
        let mut buf = [0u8; 16];
        let (n, fd) = recv(b.as_fd(), &mut [IoSliceMut::new(&mut buf)]).unwrap();
        assert_eq!(&buf[..n], b"hello");
        let fd = fd.unwrap();
        send(fd.as_fd(), &[IoSlice::new(b"via")], None).unwrap();
        let (n, none) = recv(y.as_fd(), &mut [IoSliceMut::new(&mut buf)]).unwrap();
        assert_eq!(&buf[..n], b"via");
        assert!(none.is_none());
    }
}
