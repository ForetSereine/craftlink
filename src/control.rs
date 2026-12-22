//! Client for the JSON-lines control channel shared by FilmCraft and EffectCraft.
//!
//! One request per line: `{"id", "method", "params"[, "token"]}`;
//! one reply per line: `{"id", "ok": true, "result"}` or `{"id", "ok": false, "error"}`.
//! A connection signs in first ([`crate::auth`]); releases from before that sent the token with every
//! request, which still works here. See `docs/control-protocol.md` in each of the two repositories.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::auth;

/// Both apps time a request out after 60 s; the client waits a little longer.
const READ_TIMEOUT: Duration = Duration::from_secs(90);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

struct Conn {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

pub struct Client {
    app: &'static str,
    addr: String,
    token: Option<String>,
    conn: Option<Conn>,
    next_id: u64,
    /// The app predates the sign-in: each request carries the token.
    legacy: bool,
    /// Whether an app that refuses the handshake may be sent the token itself.
    allow_legacy: bool,
}

/// A failed send. `retry` is true when the server cannot have run anything (the connection was
/// closed before or during the write, or closed without a single byte of reply).
struct SendError {
    err: anyhow::Error,
    retry: bool,
}

impl Client {
    pub fn new(app: &'static str, addr: impl Into<String>, token: Option<String>) -> Self {
        Self { app, addr: addr.into(), token, conn: None, next_id: 1, legacy: false, allow_legacy: true }
    }

    /// Never sends the token itself: for an app that published its connection, which always knows the
    /// handshake (what refuses it there is another program on a reused port).
    pub fn handshake_only(mut self) -> Self {
        self.allow_legacy = false;
        self
    }

    pub fn app(&self) -> &'static str {
        self.app
    }

    fn connect(&self) -> Result<Conn> {
        let addr = self
            .addr
            .to_socket_addrs()
            .with_context(|| format!("{}: invalid address `{}`", self.app, self.addr))?
            .next()
            .ok_or_else(|| anyhow!("{}: address not found `{}`", self.app, self.addr))?;
        let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
            .map_err(|e| anyhow!("{app} is not answering on {addr} ({e}). Turn agents on in its settings, or start it with `--control <port>`.", app = self.app, addr = self.addr))?;
        stream.set_read_timeout(Some(READ_TIMEOUT))?;
        stream.set_write_timeout(Some(READ_TIMEOUT))?;
        stream.set_nodelay(true).ok();
        Ok(Conn { reader: BufReader::new(stream.try_clone()?), writer: stream })
    }

    /// Calls a raw protocol method (`ui.inspect`, `engine.execute`…).
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let mut req = json!({"id": id, "method": method, "params": params});
        let reused = self.conn.is_some();
        if !reused {
            self.sign_in()?;
        }
        if self.legacy
            && let Some(t) = &self.token
        {
            req["token"] = json!(t);
        }
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');

        // A reused connection may have been closed by the server (FilmCraft closes it after two
        // minutes without traffic): only then, reconnect and send once more.
        let reply = match self.send(&line) {
            Ok(r) => r,
            Err(SendError { retry: true, .. }) if reused => {
                self.sign_in()?;
                self.send(&line).map_err(|e| e.err)?
            }
            Err(e) => return Err(e.err),
        };

        let v: Value = serde_json::from_str(&reply).with_context(|| format!("{}: unreadable reply `{}`", self.app, reply.trim()))?;
        if v.get("id").and_then(Value::as_u64) != Some(id) {
            self.conn = None;
            bail!("{}: unexpected reply (id) `{}`", self.app, reply.trim());
        }
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(v.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let msg = v.get("error").map(|e| e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string())).unwrap_or_else(|| "unknown error".into());
            if msg.contains("closing the connection") {
                self.conn = None;
            }
            Err(anyhow!("{}: {method}: {msg}", self.app))
        }
    }

    /// Opens a connection and signs in on it: the challenge handshake, else (an older app, which
    /// refuses it) the token in each request.
    fn sign_in(&mut self) -> Result<()> {
        self.conn = Some(self.connect()?);
        let Some(token) = self.token.clone().filter(|_| !self.legacy) else { return Ok(()) };
        let client = auth::nonce()?;
        let challenge = self.exchange("auth.challenge", json!({"clientNonce": client}));
        let Some(r) = challenge.ok().filter(|r| r["ok"] == true) else {
            if !self.allow_legacy {
                self.conn = None;
                bail!("{} on {} refused to sign in: restart the app, or another program took its port", self.app, self.addr);
            }
            self.legacy = true;
            self.conn = Some(self.connect()?);
            return Ok(());
        };
        let (server, proof) = (r["result"]["serverNonce"].as_str().unwrap_or(""), r["result"]["serverProof"].as_str().unwrap_or(""));
        let answer = auth::check_server(&token, &client, server, proof)
            .and_then(|()| auth::client_proof(&token, &client, server))
            .and_then(|proof| self.exchange("auth", json!({"proof": proof})));
        match answer {
            Ok(r) if r["ok"] == true => Ok(()),
            Ok(_) => {
                self.conn = None;
                bail!("{} refused the token", self.app)
            }
            Err(e) => {
                self.conn = None;
                Err(e.context(format!("signing in to {} on {}", self.app, self.addr)))
            }
        }
    }

    /// One sign-in request and its reply, as they are on the wire.
    fn exchange(&mut self, method: &str, params: Value) -> Result<Value> {
        let line = format!("{}\n", json!({"id": 0, "method": method, "params": params}));
        let reply = self.send(&line).map_err(|e| e.err)?;
        serde_json::from_str(&reply).with_context(|| format!("{}: unreadable reply", self.app))
    }

    /// `engine.execute {command, params}`: any engine command, never a dialog.
    pub fn exec(&mut self, command: &str, params: Value) -> Result<Value> {
        self.call("engine.execute", json!({"command": command, "params": params})).with_context(|| format!("command {command}"))
    }

    fn send(&mut self, line: &str) -> std::result::Result<String, SendError> {
        if self.conn.is_none() {
            self.conn = Some(self.connect().map_err(|err| SendError { err, retry: false })?);
        }
        let Some(conn) = self.conn.as_mut() else { unreachable!() };
        if let Err(e) = conn.writer.write_all(line.as_bytes()).and_then(|()| conn.writer.flush()) {
            self.conn = None;
            let retry = matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted);
            return Err(SendError { err: anyhow!("{}: cannot write: {e}", self.app), retry });
        }
        let mut reply = String::new();
        match conn.reader.read_line(&mut reply) {
            Ok(0) => {
                self.conn = None;
                Err(SendError { err: anyhow!("{} closed the connection", self.app), retry: true })
            }
            Ok(_) => Ok(reply),
            Err(e) => {
                self.conn = None;
                let retry = matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted);
                let what = if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) { "timed out".to_string() } else { e.to_string() };
                Err(SendError { err: anyhow!("{}: cannot read: {what}", self.app), retry })
            }
        }
    }
}
