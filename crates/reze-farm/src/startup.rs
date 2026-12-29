use std::collections::HashMap;
use std::io::{self, Read};
use std::net::{TcpListener, TcpStream};
use std::process::Child;
use std::time::{Duration, Instant};

fn remaining(end: Instant) -> io::Result<Duration> {
    end.checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "worker startup deadline exceeded"))
}

pub(super) fn accept(
    listener: &TcpListener,
    pending: &mut HashMap<usize, Child>,
    end: Instant,
) -> Result<TcpStream, String> {
    loop {
        for (id, child) in pending.iter_mut() {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| format!("worker {id} status: {e}"))?
            {
                return Err(format!("worker {id} exited before Hello ({status})"));
            }
        }
        let left =
            remaining(end).map_err(|e| format!("accept: {e}, pending {:?}", pending.keys()))?;
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).map_err(|e| e.to_string())?;
                return Ok(stream);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(left.min(Duration::from_millis(10)))
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("coordinator accept failed: {e}")),
        }
    }
}

// Recompute on every partial read so a trickled frame cannot renew the budget.
pub(super) struct Greeting<'a>(pub &'a mut TcpStream, pub Instant);
impl Read for Greeting<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(remaining(self.1)?))?;
        match self.0.read(bytes) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "worker Hello timed out",
                ))
            }
            result => result,
        }
    }
}

pub(super) fn welcome_timeout(end: Instant) -> Result<Duration, String> {
    remaining(end).map_err(|e| format!("Welcome: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::read_frame;
    fn listener() -> TcpListener {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        l
    }

    #[test]
    fn exited_before_connect() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        child.wait().unwrap();
        let err = accept(
            &listener(),
            &mut HashMap::from([(7, child)]),
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(err.contains("worker 7 exited"), "{err}");
    }

    #[test]
    fn missing_connection() {
        let err = accept(
            &listener(),
            &mut HashMap::new(),
            Instant::now() + Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(err.contains("deadline"));
    }

    #[test]
    fn silent_and_partial_hello() {
        use std::io::Write;
        for prefix in [&[][..], &[9, 0], &[9, 0, 0, 0, 1]] {
            let l = listener();
            let mut client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            client.write_all(prefix).unwrap();
            let mut stream = accept(
                &l,
                &mut HashMap::new(),
                Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
            let err = read_frame(&mut Greeting(
                &mut stream,
                Instant::now() + Duration::from_millis(100),
            ))
            .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        }
    }
}
