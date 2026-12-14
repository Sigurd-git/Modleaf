//! A one-request Rust protocol for user-authorized, local command plugins.
//! The host never sends chat messages, archive metadata or credentials.
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const API: u16 = 1;
pub const LIMIT: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub id: String,
    pub label: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub api: u16,
    pub id: String,
    pub name: String,
    pub version: String,
    pub target: String,
    pub description: String,
    pub actions: Vec<Action>,
}
pub fn valid_id(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && !s.contains("..")
        && !s.ends_with('.')
}
impl Manifest {
    pub fn validate(&self) -> Result<(), &'static str> {
        let text = |s: &str, max: usize| {
            !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
        };
        if self.api != API {
            return Err("Unsupported plugin protocol");
        }
        if !valid_id(&self.id)
            || !valid_id(&self.target)
            || !valid_id(&self.version)
            || !text(&self.name, 160)
            || !text(&self.description, 1024)
            || !(1..=32).contains(&self.actions.len())
        {
            return Err("Invalid plugin manifest");
        }
        for (i, a) in self.actions.iter().enumerate() {
            if !valid_id(&a.id)
                || !text(&a.label, 160)
                || self.actions[..i].iter().any(|b| b.id == a.id)
            {
                return Err("Invalid or duplicated action");
            }
        }
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub api: u16,
    pub plugin: String,
    pub target: String,
    pub action: String,
    pub input: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub api: u16,
    pub plugin: String,
    pub action: String,
    pub ok: bool,
    pub text: String,
}
pub fn serve(
    manifest: &str,
    handle: impl FnOnce(&str, &str) -> Result<String, String>,
) -> io::Result<()> {
    let m: Manifest = serde_json::from_str(manifest)?;
    m.validate().map_err(io::Error::other)?;
    let mut data = Vec::new();
    io::stdin()
        .lock()
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > LIMIT {
        return Err(io::Error::other("Input too large"));
    }
    let req: Request = serde_json::from_slice(&data)?;
    if req.api != API
        || req.plugin != m.id
        || req.target != m.target
        || !m.actions.iter().any(|a| a.id == req.action)
    {
        return Err(io::Error::other("Unknown command or plugin"));
    }
    let result = handle(&req.action, &req.input);
    let response = Response {
        api: API,
        plugin: m.id,
        action: req.action,
        ok: result.is_ok(),
        text: result.unwrap_or_else(|e| e),
    };
    let bytes = serde_json::to_vec(&response)?;
    if bytes.len() > LIMIT {
        return Err(io::Error::other("Output too large"));
    }
    io::stdout().lock().write_all(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manifest_does_not_allow_path_components_or_duplicate_actions() {
        assert!(!valid_id("../abc"));
        assert!(!valid_id(".hidden"));
        let mut m: Manifest =
            serde_json::from_str(include_str!("../../../examples/text-utils/modleaf.json"))
                .unwrap();
        assert!(m.validate().is_ok());
        m.actions.push(m.actions[0].clone());
        assert!(m.validate().is_err());
    }
}
