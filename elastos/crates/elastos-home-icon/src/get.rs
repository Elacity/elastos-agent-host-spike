//! Gets the maker's files. Like the installer: HTTPS only, redirects included.
//! Plain HTTP goes only to this computer itself, which the tests use, and
//! follows no redirect.

use std::io::{Read, Write};
use std::time::Duration;

use sha2::{Digest, Sha256};

const TRIES: u32 = 10;

pub struct Maker {
    agent: ureq::Agent,
    gateway: String,
    pause: Duration,
}

impl Maker {
    pub fn at(gateway: &str) -> Result<Self, String> {
        let gateway = gateway.trim_end_matches('/').to_owned();
        let own = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"]
            .iter()
            .any(|start| {
                gateway.strip_prefix(start).is_some_and(|port| {
                    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
                })
            });
        if !own && !gateway.starts_with("https://") {
            return Err(format!("{gateway} is not HTTPS"));
        }
        // A stream that stands still for a minute has failed; there is no
        // limit for the whole.
        let agent = ureq::AgentBuilder::new()
            .https_only(!own)
            .redirects(if own { 0 } else { 5 })
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(60))
            .build();
        let pause = Duration::from_secs(if own { 0 } else { 2 });
        Ok(Self {
            agent,
            gateway,
            pause,
        })
    }

    fn ask(&self, path: &str, from: u64) -> Result<ureq::Response, String> {
        let mut request = self.agent.get(&format!("{}/{path}", self.gateway));
        if from > 0 {
            request = request.set("Range", &format!("bytes={from}-"));
        }
        let answer = request.call().map_err(|error| error.to_string())?;
        match answer.status() {
            200 | 206 => Ok(answer),
            other => Err(format!("{path}: {other}")),
        }
    }

    /// A small file, whole.
    pub fn small(&self, path: &str) -> Result<Vec<u8>, String> {
        const LIMIT: u64 = 16 << 20;
        let mut bytes = Vec::new();
        self.ask(path, 0)?
            .into_reader()
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err(format!("{path} is too large"));
        }
        Ok(bytes)
    }

    /// A large file, written as it comes. A broken stream goes on where it
    /// stopped. Only the exact bytes of `sha256` are a success.
    pub fn large(
        &self,
        path: &str,
        sha256: &str,
        size: Option<u64>,
        out: &mut impl Write,
        mut seen: impl FnMut(u64, Option<u64>) -> Result<(), String>,
    ) -> Result<(), String> {
        let (mut digest, mut have, mut last) = (Sha256::new(), 0_u64, String::new());
        for attempt in 0..TRIES {
            if attempt > 0 {
                seen(have, size)?;
                std::thread::sleep(self.pause);
            }
            let answer = match self.ask(path, have) {
                Ok(answer) => answer,
                Err(error) => {
                    last = error;
                    continue;
                }
            };
            // An answer from the start again: skip what is already written.
            let mut skip = if answer.status() == 206 { 0 } else { have };
            let mut stream = answer.into_reader();
            let mut buffer = vec![0; 1 << 16];
            let ended = loop {
                let read = match stream.read(&mut buffer) {
                    Ok(0) => break true,
                    Ok(read) => read,
                    Err(error) => {
                        last = error.to_string();
                        break false;
                    }
                };
                let known = skip.min(read as u64) as usize;
                skip -= known as u64;
                let fresh = &buffer[known..read];
                have += fresh.len() as u64;
                if size.is_some_and(|size| have > size) {
                    return Err(format!("{path} is larger than its release says"));
                }
                digest.update(fresh);
                out.write_all(fresh).map_err(|error| error.to_string())?;
                seen(have, size)?;
            };
            if ended && size.is_none_or(|size| have == size) {
                let found = crate::release::hex(&digest.finalize());
                return if found == sha256 {
                    Ok(())
                } else {
                    Err(format!("{path}: the checksum differs"))
                };
            }
        }
        Err(format!("{path}: {last}"))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    pub type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    /// The maker's place on this computer. `cut` ends the first answer for a
    /// large file after that many bytes.
    pub fn serve(files: Files, cut: Option<usize>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (told, mut cut) = (asked.clone(), cut);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                let path = first.split(' ').nth(1).unwrap()[1..].to_owned();
                let mut from = 0;
                for line in lines
                    .map_while(Result::ok)
                    .take_while(|line| !line.is_empty())
                {
                    if let Some(range) = line.to_lowercase().strip_prefix("range: bytes=") {
                        from = range.trim_end_matches('-').parse().unwrap();
                    }
                }
                told.lock().unwrap().push(format!("{path}@{from}"));
                let Some(body) = files.lock().unwrap().get(&path).cloned() else {
                    let _ = write!(stream, "HTTP/1.1 404 No\r\nContent-Length: 0\r\n\r\n");
                    continue;
                };
                let rest = &body[from..];
                let status = if from > 0 { "206 Part" } else { "200 OK" };
                let length = rest.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n"
                );
                let some = cut.take_if(|cut| *cut < length).unwrap_or(length);
                let _ = stream.write_all(&rest[..some]);
            }
        });
        (gateway, asked)
    }

    #[test]
    fn a_broken_stream_goes_on_where_it_stopped() {
        let body: Vec<u8> = (0..300_000_u32).map(|n| (n % 251) as u8).collect();
        let sha = crate::release::hex(&Sha256::digest(&body));
        let files = Files::default();
        files.lock().unwrap().insert("big".into(), body.clone());
        let (gateway, asked) = serve(files, Some(100_000));
        let (mut out, mut most) = (Vec::new(), 0);
        Maker::at(&gateway)
            .unwrap()
            .large("big", &sha, Some(300_000), &mut out, |have, _| {
                assert!(have >= most);
                most = have;
                Ok(())
            })
            .unwrap();
        assert!(out == body && most == 300_000);
        assert_eq!(*asked.lock().unwrap(), ["big@0", "big@100000"]);
    }

    #[test]
    fn other_bytes_more_bytes_and_a_missing_file_are_refused() {
        let files = Files::default();
        files.lock().unwrap().insert("big".into(), vec![1; 100]);
        let (gateway, _) = serve(files, None);
        let maker = Maker::at(&gateway).unwrap();
        let sha = crate::release::hex(&Sha256::digest([1; 100]));
        let get = |path: &str, sha: &str, size| {
            maker.large(path, sha, size, &mut Vec::new(), |_, _| Ok(()))
        };
        get("big", &sha, None).unwrap();
        assert!(get("big", &"0".repeat(64), Some(100))
            .unwrap_err()
            .contains("checksum"));
        assert!(get("big", &sha, Some(99)).unwrap_err().contains("larger"));
        assert!(get("none", &sha, None).unwrap_err().contains("404"));
        assert!(maker.small("none").is_err());
    }

    #[test]
    fn only_https_or_this_computer_itself() {
        for (gateway, ok) in [
            ("https://maker.example", true),
            ("http://127.0.0.1:81", true),
            ("http://maker.example", false),
            ("http://127.0.0.1:81@maker.example", false),
            ("http://localhost.example:81", false),
            ("ftp://maker.example", false),
        ] {
            assert_eq!(Maker::at(gateway).is_ok(), ok, "{gateway}");
        }
    }
}
