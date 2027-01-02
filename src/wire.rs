//! What the parts of fsb say to each other over a Unix socket: frames, each a kind and some
//! fields, with open files beside them. Between the keeper and the part inside a sandbox, the
//! other side can be hostile: what comes out of it is `News`, which has one size.
use std::io::{self, ErrorKind, Read, Write};
use std::mem::{MaybeUninit, size_of};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// More than the arguments and environment of any command.
const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_FILES: usize = 3;
const HEADER: usize = 5;

/// What a frame is about. Each says who sends it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u8)]
pub enum Kind {
    // The keeper, to an fsb that the user ran.
    /// The run is ready.
    Ready = 1,
    /// Why not. Nothing was started.
    Refused,
    /// It is part of the run now. Where each fsb starts its own command, this says how.
    Start,
    /// The command is known to all that would end it, and can go on.
    Go,
    /// The command has ended: its exit status, or why it did not start.
    Over,
    Failed,
    /// All is done for this fsb. Has what the user should know.
    Done,

    // An fsb that the user ran, to the keeper.
    Join,
    /// Its command, before it becomes what it is to be, says which session it is in.
    Session,
    /// A signal for the command.
    Signal,
    /// The command has ended.
    End,

    // The keeper, to the part of fsb inside. It sends Signal and End on too.
    Order,
}

impl Kind {
    fn from(byte: u8) -> Option<Self> {
        use Kind::*;
        const ALL: [Kind; 12] =
            [Ready, Refused, Start, Go, Over, Failed, Done, Join, Session, Signal, End, Order];
        ALL.into_iter().find(|kind| *kind as u8 == byte)
    }
}

#[derive(Debug)]
pub struct Frame {
    pub kind: Kind,
    pub fields: Vec<Vec<u8>>,
    pub files: Vec<OwnedFd>,
}

impl Frame {
    /// The field at a place, which is empty if there is none.
    pub fn field(&self, at: usize) -> &[u8] {
        self.fields.get(at).map_or(&[], Vec::as_slice)
    }

    pub fn number(&self, at: usize) -> Option<i32> {
        Some(i32::from_le_bytes(self.field(at).try_into().ok()?))
    }
}

/// Fields as one text of bytes, each after its length.
pub fn pack<T: AsRef<[u8]>>(fields: impl IntoIterator<Item = T>) -> Vec<u8> {
    let mut packed = Vec::new();
    for field in fields {
        let field = field.as_ref();
        packed.extend((field.len() as u32).to_le_bytes());
        packed.extend(field);
    }
    packed
}

pub fn unpack(mut packed: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut fields = Vec::new();
    while !packed.is_empty() {
        let (length, rest) = packed.split_first_chunk::<4>()?;
        let (field, rest) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        fields.push(field.to_vec());
        packed = rest;
    }
    Some(fields)
}

/// One end of a connection.
pub struct Wire {
    stream: UnixStream,
    /// How long the other side may take to send or to read one frame, once it has begun.
    patience: Option<Duration>,
}

impl Wire {
    /// For who has nothing else to do than to wait for the other side.
    pub fn new(stream: UnixStream) -> Self {
        Self { stream, patience: None }
    }

    /// For who must not be held up by the other side.
    pub fn impatient(stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self { stream, patience: Some(Duration::from_secs(5)) })
    }

    pub fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    pub fn send(&self, kind: Kind, fields: &[&[u8]], files: &[RawFd]) -> io::Result<()> {
        let body = pack(fields);
        if body.len() > MAX_FRAME || files.len() > MAX_FILES {
            return Err(io::Error::new(ErrorKind::InvalidInput, "too much for one command"));
        }
        let mut bytes = vec![kind as u8];
        bytes.extend((body.len() as u32).to_le_bytes());
        bytes.extend(body);
        let deadline = self.deadline();
        let mut sent =
            self.again(libc::POLLOUT, deadline, || send_with(self.fd(), &bytes, files))?;
        while sent < bytes.len() {
            sent += self.again(libc::POLLOUT, deadline, || {
                match (&self.stream).write(&bytes[sent..])? {
                    0 => Err(ErrorKind::WriteZero.into()),
                    count => Ok(count),
                }
            })?;
        }
        Ok(())
    }

    /// None if the other side has closed.
    pub fn receive(&self) -> io::Result<Option<Frame>> {
        let deadline = self.deadline();
        let mut files = Vec::new();
        let mut header = [0; HEADER];
        let first = || receive_with(self.fd(), &mut header, &mut files);
        let got = self.again(libc::POLLIN, deadline, first)?;
        if got == 0 {
            return Ok(None);
        }
        self.fill(&mut header[got..], deadline)?;
        let wrong = || io::Error::new(ErrorKind::InvalidData, "that is no word of fsb's");
        let (kind, length) = header.split_first().ok_or_else(wrong)?;
        let length = u32::from_le_bytes(length.try_into().map_err(|_| wrong())?) as usize;
        let kind = Kind::from(*kind).filter(|_| length <= MAX_FRAME).ok_or_else(wrong)?;
        let mut body = vec![0; length];
        self.fill(&mut body, deadline)?;
        Ok(Some(Frame { kind, fields: unpack(&body).ok_or_else(wrong)?, files }))
    }

    fn fill(&self, mut space: &mut [u8], deadline: Option<Instant>) -> io::Result<()> {
        while !space.is_empty() {
            let count =
                self.again(libc::POLLIN, deadline, || match (&self.stream).read(space)? {
                    0 => Err(ErrorKind::UnexpectedEof.into()),
                    count => Ok(count),
                })?;
            space = &mut space[count..];
        }
        Ok(())
    }

    fn deadline(&self) -> Option<Instant> {
        self.patience.map(|patience| Instant::now() + patience)
    }

    /// Does something once the socket is ready for it.
    fn again<T>(
        &self,
        events: libc::c_short,
        deadline: Option<Instant>,
        mut act: impl FnMut() -> io::Result<T>,
    ) -> io::Result<T> {
        loop {
            match act() {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    let left = match deadline {
                        Some(deadline) => deadline.saturating_duration_since(Instant::now()),
                        None => Duration::from_secs(60),
                    };
                    if left.is_zero() {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    wait(&mut [poll_for(self.fd(), events)], Some(left))?;
                }
                done => return done,
            }
        }
    }
}

/// What the part inside tells the keeper. It always has the same size, so there is nothing in
/// it that could be too long.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum News {
    Ready,
    /// A command has ended, with this exit status.
    Ended(u32, u8),
    /// A command could not be started, for this error of the system.
    Failed(u32, i32),
}

const NEWS: usize = 9;

impl News {
    #[cfg_attr(target_os = "macos", allow(dead_code, reason = "only Linux has a part inside"))]
    pub fn to_bytes(self) -> [u8; NEWS] {
        let (kind, number, value) = match self {
            Self::Ready => (1, 0, 0),
            Self::Ended(number, status) => (2, number, i32::from(status)),
            Self::Failed(number, error) => (3, number, error),
        };
        let mut bytes = [kind; NEWS];
        bytes[1..5].copy_from_slice(&number.to_le_bytes());
        bytes[5..].copy_from_slice(&value.to_le_bytes());
        bytes
    }

    fn from(bytes: &[u8; NEWS]) -> Option<Self> {
        let number = u32::from_le_bytes(*bytes[1..].first_chunk()?);
        let value = i32::from_le_bytes(*bytes[5..].first_chunk()?);
        match bytes[0] {
            1 => Some(Self::Ready),
            2 => Some(Self::Ended(number, value.try_into().ok()?)),
            3 => Some(Self::Failed(number, value)),
            _ => None,
        }
    }
}

/// Reads news without ever waiting for the rest of one: who is inside could send half.
#[derive(Default)]
pub struct Newsreader {
    bytes: [u8; NEWS],
    count: usize,
}

impl Newsreader {
    /// None if there is no whole one yet. Fails if the other side has closed, or talks nonsense.
    pub fn read(&mut self, wire: &Wire) -> io::Result<Option<News>> {
        match (&wire.stream).read(&mut self.bytes[self.count..]) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(count) => self.count += count,
            Err(error)
                if [ErrorKind::WouldBlock, ErrorKind::Interrupted].contains(&error.kind()) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        if self.count < NEWS {
            return Ok(None);
        }
        self.count = 0;
        News::from(&self.bytes).map(Some).ok_or_else(|| ErrorKind::InvalidData.into())
    }
}

/// A frame with one number in it, made without any memory of its own: for a signal handler, and
/// for a process between fork and exec.
pub fn with_number(kind: Kind, number: i32) -> [u8; HEADER + 8] {
    let mut bytes = [0; HEADER + 8];
    bytes[0] = kind as u8;
    bytes[1] = 8;
    bytes[5] = 4;
    bytes[9..].copy_from_slice(&number.to_le_bytes());
    bytes
}

/// Says which session this process is in, and waits until the keeper lets it go on. Only
/// async-signal-safe calls.
pub fn ask_to_go(fd: RawFd) -> io::Result<()> {
    // SAFETY: getsid takes a plain value, and each buffer is as long as stated.
    unsafe {
        let asks = with_number(Kind::Session, libc::getsid(0));
        if libc::write(fd, asks.as_ptr().cast(), asks.len()) != asks.len() as isize {
            return Err(io::Error::from_raw_os_error(libc::EPIPE));
        }
        let mut answer = [0u8; HEADER];
        let mut got = 0;
        while got < HEADER {
            match libc::read(fd, answer[got..].as_mut_ptr().cast(), HEADER - got) {
                count @ 1.. => got += count as usize,
                -1 if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) => {}
                _ => return Err(io::Error::from_raw_os_error(libc::EPIPE)),
            }
        }
        match answer[0] == Kind::Go as u8 {
            true => Ok(()),
            false => Err(io::Error::from_raw_os_error(libc::EPIPE)),
        }
    }
}

pub fn poll_for(fd: RawFd, events: libc::c_short) -> libc::pollfd {
    libc::pollfd { fd, events, revents: 0 }
}

/// Waits until something happens at one of them, or the time is over.
pub fn wait(fds: &mut [libc::pollfd], most: Option<Duration>) -> io::Result<()> {
    let most = most.map_or(-1, |most| most.as_millis().clamp(1, 60_000) as i32);
    // SAFETY: the list is as long as stated.
    if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, most) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(error);
        }
        // What was asked for is not what has happened.
        fds.iter_mut().for_each(|fd| fd.revents = 0);
    }
    Ok(())
}

/// Room for a control message with files, aligned as that has to be.
type Control = [MaybeUninit<u64>; 8];

fn message(part: &mut libc::iovec, control: &mut Control, length: usize) -> libc::msghdr {
    // SAFETY: all zeros is an empty message. Its private padding keeps it from being written out.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = part;
    message.msg_iovlen = 1;
    if length > 0 {
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = length as _;
    }
    message
}

fn send_with(fd: RawFd, bytes: &[u8], files: &[RawFd]) -> io::Result<usize> {
    let mut part = libc::iovec { iov_base: bytes.as_ptr() as *mut _, iov_len: bytes.len() };
    let mut control: Control = [MaybeUninit::zeroed(); 8];
    let size = size_of_val(files) as u32;
    // SAFETY: CMSG_SPACE only counts. The control buffer has room for MAX_FILES, and `send`
    // lets no more through. The pointers live until the call is over.
    let sent = unsafe {
        let length = if files.is_empty() { 0 } else { libc::CMSG_SPACE(size) as usize };
        assert!(length <= size_of::<Control>());
        let message = message(&mut part, &mut control, length);
        if !files.is_empty() {
            let head = libc::CMSG_FIRSTHDR(&message);
            (*head).cmsg_level = libc::SOL_SOCKET;
            (*head).cmsg_type = libc::SCM_RIGHTS;
            (*head).cmsg_len = libc::CMSG_LEN(size) as _;
            let data = libc::CMSG_DATA(head).cast::<RawFd>();
            for (i, file) in files.iter().enumerate() {
                data.add(i).write_unaligned(*file);
            }
        }
        libc::sendmsg(fd, &message, 0)
    };
    usize::try_from(sent).map_err(|_| io::Error::last_os_error())
}

fn receive_with(fd: RawFd, bytes: &mut [u8], files: &mut Vec<OwnedFd>) -> io::Result<usize> {
    let mut part = libc::iovec { iov_base: bytes.as_mut_ptr().cast(), iov_len: bytes.len() };
    let mut control: Control = [MaybeUninit::zeroed(); 8];
    // SAFETY: the buffers are as long as stated. Each descriptor in the message is new and
    // nobody else's. More than there is room for are closed by the system.
    unsafe {
        let room = libc::CMSG_SPACE((MAX_FILES * size_of::<RawFd>()) as u32) as usize;
        let mut message = message(&mut part, &mut control, room);
        let got = libc::recvmsg(fd, &mut message, 0);
        let got = usize::try_from(got).map_err(|_| io::Error::last_os_error())?;
        let mut head = libc::CMSG_FIRSTHDR(&message);
        while !head.is_null() {
            if (*head).cmsg_level == libc::SOL_SOCKET && (*head).cmsg_type == libc::SCM_RIGHTS {
                let size = (*head).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let data = libc::CMSG_DATA(head).cast::<RawFd>();
                for i in 0..size / size_of::<RawFd>() {
                    let file = data.add(i).read_unaligned();
                    libc::fcntl(file, libc::F_SETFD, libc::FD_CLOEXEC);
                    files.push(OwnedFd::from_raw_fd(file));
                }
            }
            head = libc::CMSG_NXTHDR(&message, head);
        }
        Ok(got)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Wire, Wire) {
        let (a, b) = UnixStream::pair().unwrap();
        (Wire::new(a), Wire::impatient(b).unwrap())
    }

    /// Each list of up to three fields of a few lengths, also one in another.
    #[test]
    fn what_is_packed_comes_out_the_same_and_nothing_else_does() {
        let fields = [&b""[..], b"a", b"\x01\0\0\0", b"\0\0\0\0\0"];
        let mut lists = vec![vec![]];
        for at in 0..3 {
            let longer = lists.iter().filter(|list: &&Vec<Vec<u8>>| list.len() == at);
            let longer: Vec<_> = longer
                .flat_map(|list| fields.map(|field| [&list[..], &[field.to_vec()]].concat()))
                .collect();
            lists.extend(longer);
        }
        for list in &lists {
            let packed = pack(list);
            assert_eq!(unpack(&packed).as_ref(), Some(list));
            assert_eq!(unpack(&pack([&packed])), Some(vec![packed.clone()]));
            for end in 0..packed.len() {
                // Cut short it is a shorter list, or nothing.
                let cut = unpack(&packed[..end]);
                assert!(cut.is_none_or(|cut| cut.len() < list.len() && list.starts_with(&cut)));
            }
        }
        assert_eq!(unpack(&[255; 9]), None);
    }

    #[test]
    fn a_frame_arrives_with_its_files_however_long_it_is() {
        for length in [0, 1, 100_000, 3_000_000] {
            let (ours, theirs) = pair();
            let (file, other) = UnixStream::pair().unwrap();
            let long = vec![7; length];
            let sends = std::thread::spawn(move || {
                let files = [file.as_raw_fd(), 0, file.as_raw_fd()];
                ours.send(Kind::Join, &[b"a", &long], &files).unwrap();
            });
            wait(&mut [poll_for(theirs.fd(), libc::POLLIN)], None).unwrap();
            let frame = theirs.receive().unwrap().unwrap();
            sends.join().unwrap();
            assert_eq!(
                (frame.kind, frame.field(0), frame.field(1).len()),
                (Kind::Join, &b"a"[..], length)
            );
            UnixStream::from(frame.files[2].try_clone().unwrap()).write_all(b"x").unwrap();
            let mut got = [0];
            (&other).read_exact(&mut got).unwrap();
            assert_eq!((&got, frame.files.len()), (b"x", 3));
            assert!(theirs.receive().unwrap().is_none());
        }
        let (ours, theirs) = pair();
        (&ours.stream).write_all(&with_number(Kind::Signal, 15)).unwrap();
        let frame = theirs.receive().unwrap().unwrap();
        assert_eq!((frame.kind, frame.number(0), frame.number(1)), (Kind::Signal, Some(15), None));
    }

    /// Each first byte, with lengths around the limit: none makes room for what is too long.
    #[test]
    fn nonsense_is_refused() {
        for kind in 0..=255u8 {
            for length in [0, 3, MAX_FRAME as u32 + 1, u32::MAX] {
                let (ours, theirs) = pair();
                let bytes = [&[kind][..], &length.to_le_bytes(), &[9; 3]].concat();
                (&ours.stream).write_all(&bytes).unwrap();
                let good = Kind::from(kind).is_some() && length == 0;
                assert_eq!(theirs.receive().is_ok(), good, "{kind} {length}");
            }
        }
    }

    /// It is refused by its length, without waiting for the rest of it.
    #[test]
    fn what_is_too_long_is_refused_at_once() {
        let (ours, theirs) = pair();
        let length = MAX_FRAME as u32 + 1;
        (&ours.stream)
            .write_all(&[&[Kind::Join as u8][..], &length.to_le_bytes()].concat())
            .unwrap();
        assert_eq!(theirs.receive().unwrap_err().kind(), ErrorKind::InvalidData);
    }

    /// Cut into two parts at each place, so that a half never holds the keeper up.
    #[test]
    fn news_is_whole_or_not_there() {
        let all = [News::Ready, News::Ended(7, 255), News::Failed(u32::MAX, -1)];
        for news in all {
            for at in 0..=NEWS {
                let (ours, theirs) = pair();
                let (bytes, mut reader) = (news.to_bytes(), Newsreader::default());
                let mut got = Vec::new();
                for part in [&bytes[..at], &bytes[at..]] {
                    (&ours.stream).write_all(part).unwrap();
                    got.extend(reader.read(&theirs).unwrap());
                }
                got.extend(reader.read(&theirs).unwrap());
                assert_eq!(got, [news]);
            }
        }
        for (kind, value) in [(0, 0), (4, 0), (2, 256), (2, -1)] {
            let mut bytes = News::Ready.to_bytes();
            bytes[0] = kind;
            bytes[5..].copy_from_slice(&i32::to_le_bytes(value));
            assert_eq!(News::from(&bytes), None);
        }
    }
}
