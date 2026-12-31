//! 通信のテストのための、手元のサーバー。
use super::{Method, Offline, Request, Response};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// 届いた要求。
#[derive(Clone)]
pub struct Seen {
    pub line: String,
    pub headers: Vec<String>,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find_map(|h| {
            let (n, value) = h.split_once(':')?;
            n.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

/// 手元のサーバー。`answer` が空なら答えずに、`Connection: close` があれば答えてから切る。
pub fn serve(answer: impl Fn(&Seen) -> Vec<u8> + Send + Sync + 'static) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (seen, answer) = (Arc::new(Mutex::new(Vec::new())), Arc::new(answer));
    let all = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let (seen, answer) = (seen.clone(), answer.clone());
            thread::spawn(move || talk(stream.unwrap(), &seen, &*answer));
        }
    });
    (url, all)
}

fn talk(mut stream: TcpStream, all: &Mutex<Vec<Seen>>, answer: &dyn Fn(&Seen) -> Vec<u8>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    loop {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            match line.trim_end_matches(['\r', '\n']) {
                "" => break,
                line => lines.push(line.to_owned()),
            }
        }
        let mut seen = Seen { line: lines.remove(0), headers: lines, body: Vec::new() };
        let length = seen.header("Content-Length").map_or(0, |n| n.parse().unwrap());
        seen.body = vec![0; length];
        reader.read_exact(&mut seen.body).unwrap();
        all.lock().unwrap().push(seen.clone());
        let bytes = answer(&seen);
        let close = bytes.windows(17).any(|part| part == b"Connection: close");
        if bytes.is_empty() || stream.write_all(&bytes).is_err() || close {
            return;
        }
    }
}

pub fn reply(status: &str, body: &[u8]) -> Vec<u8> {
    let head = format!("HTTP/1.1 {status}\r\nMemoris-Api: 1\r\nContent-Length: {}\r\n\r\n", body.len());
    [head.as_bytes(), body].concat()
}

pub fn get(target: &str) -> Request {
    Request { method: Method::Get, target: target.into(), headers: Vec::new(), body: Vec::new() }
}

pub fn put(target: &str, body: Vec<u8>) -> Request {
    Request { method: Method::Put, target: target.into(), headers: vec![("Memoris-Base", "7".into())], body }
}

pub fn bodies(answers: Vec<Result<Response, Offline>>) -> Vec<Option<Vec<u8>>> {
    answers.into_iter().map(|a| a.ok().map(|r| r.body)).collect()
}

/// 要求の先頭だけを読み、残りの読み書きを `rest` に任せるサーバー。
pub fn raw(rest: impl Fn(&mut BufReader<TcpStream>) + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let rest = Arc::new(rest);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let rest = rest.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    line.clear();
                }
                rest(&mut reader);
            });
        }
    });
    url
}

/// 16 KB を、3 秒あまりかけて返す。
pub fn trickle(reader: &mut BufReader<TcpStream>) {
    let stream = reader.get_mut();
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16000\r\n\r\n");
    for _ in 0..8 {
        thread::sleep(Duration::from_millis(400));
        let _ = stream.write_all(&[b'x'; 2000]);
    }
}
