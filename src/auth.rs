//! The Craft apps' challenge handshake: the app proves it holds the token first, then craftlink
//! does, and the token itself never crosses the wire.

use anyhow::{Result, anyhow, bail};
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// The labels every Craft app uses, whatever its own name.
const SERVER: &str = "photocraft-control-v1 server";
const CLIENT: &str = "photocraft-control-v1 client";

pub fn is_hex256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn nonce() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no secure random numbers: {e}"))?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn mac(token: &str, label: &str, client: &str, server: &str) -> Result<Hmac<Sha256>> {
    let mut m = Hmac::<Sha256>::new_from_slice(token.to_ascii_lowercase().as_bytes()).map_err(|e| anyhow!("unusable token: {e}"))?;
    m.update(format!("{label}\n{}\n{}", client.to_ascii_lowercase(), server.to_ascii_lowercase()).as_bytes());
    Ok(m)
}

/// craftlink's own proof for `auth {proof}`.
pub fn client_proof(token: &str, client: &str, server: &str) -> Result<String> {
    Ok(hex(&mac(token, CLIENT, client, server)?.finalize().into_bytes()))
}

/// The app's side, for tests and mock servers.
pub fn server_proof(token: &str, client: &str, server: &str) -> Result<String> {
    Ok(hex(&mac(token, SERVER, client, server)?.finalize().into_bytes()))
}

/// Checks the app's proof (in constant time) before anything secret is derived for it.
pub fn check_server(token: &str, client: &str, server: &str, proof: &str) -> Result<()> {
    if !is_hex256(server) || !is_hex256(proof) {
        bail!("malformed handshake");
    }
    let raw: Vec<u8> = (0..64).step_by(2).filter_map(|i| u8::from_str_radix(&proof[i..i + 2], 16).ok()).collect();
    mac(token, SERVER, client, server)?.verify_slice(&raw).map_err(|_| anyhow!("the program on this port does not hold the token (a restarted app, or another program)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_side_proves_the_token_under_its_own_label() {
        let (t, c, s) = ("ab".repeat(32), nonce().unwrap(), nonce().unwrap());
        let p = server_proof(&t, &c, &s).unwrap();
        check_server(&t, &c, &s, &p).unwrap();
        assert!(check_server(&"cd".repeat(32), &c, &s, &p).is_err());
        assert!(check_server(&t, &c, &s, &client_proof(&t, &c, &s).unwrap()).is_err());
        assert!(check_server(&t, &c, &s, "é").is_err());
        assert_ne!(c, s);
    }
}
