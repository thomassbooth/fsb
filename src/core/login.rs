//! What of an agent's login is shared between its homes. An agent can write anything in
//! its file, so only the one field that is the login ever leaves it.

use std::path::{Path, PathBuf};

/// The file in an agent's home that has its login, and the field in that which is it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Login {
    pub folder: &'static str,
    pub file: &'static str,
    pub field: &'static str,
    /// A file for a new home that gets a login, and its text: without it the agent asks to
    /// be set up and signed in all the same.
    pub welcomed: (&'static str, &'static str),
}

impl Login {
    /// The file's path in a home.
    pub fn path(&self) -> PathBuf {
        Path::new(self.folder).join(self.file)
    }

    /// The login in a file's text, as JSON. None if it has none, or is not JSON.
    pub fn read<'a>(&self, text: &'a str) -> Option<&'a str> {
        let mut members = members(text)?.into_iter().rev();
        let (_, value) = members.find(|(name, _)| self.is(name))?;
        value.starts_with('{').then_some(value)
    }

    /// A file's text with this login in it, and with what else it had.
    pub fn write(&self, text: &str, login: &str) -> String {
        let others = members(text).unwrap_or_default();
        let others = others.into_iter().filter(|(name, _)| !self.is(name));
        let mut all: Vec<_> = others.map(|(name, value)| format!("{name}:{value}")).collect();
        all.push(format!("\"{}\":{login}", self.field));
        format!("{{{}}}", all.join(","))
    }

    fn is(&self, name: &str) -> bool {
        name.strip_prefix('"').and_then(|name| name.strip_suffix('"')) == Some(self.field)
    }
}

/// What to do about a login in a home and the shared one.
#[derive(Debug, PartialEq)]
pub enum Sync {
    Nothing,
    /// The agent has renewed it: share that.
    Share,
    /// Another run has: take that.
    Take,
}

/// `last` is the login that the two had when they were last the same.
pub fn sync(last: Option<&str>, home: Option<&str>, shared: Option<&str>) -> Sync {
    match (home, shared) {
        (Some(_), _) if home != last && home != shared => Sync::Share,
        // Not if the agent has none any more: it was signed out in this run.
        (_, Some(_)) if home == last && shared != last => Sync::Take,
        _ => Sync::Nothing,
    }
}

/// The names and values of a JSON object, as they are written. None if it is not one.
fn members(text: &str) -> Option<Vec<(&str, &str)>> {
    let mut json = Json { text, at: 0, depth: 0 };
    json.space();
    let members = json.object()?;
    json.space();
    (json.at == text.len()).then_some(members)
}

struct Json<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

impl<'a> Json<'a> {
    fn next(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Goes past a byte if it is there.
    fn skip(&mut self, byte: u8) -> bool {
        let is_there = self.next() == Some(byte);
        self.at += usize::from(is_there);
        is_there
    }

    fn space(&mut self) {
        while matches!(self.next(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn value(&mut self) -> Option<()> {
        const DEPTH: usize = 32;
        self.depth += 1;
        if self.depth > DEPTH {
            return None;
        }
        match self.next()? {
            b'{' => drop(self.object()?),
            b'[' => self.array()?,
            b'"' => self.string()?,
            b'-' | b'0'..=b'9' => self.number()?,
            _ => {
                let rest = &self.text[self.at..];
                self.at += ["true", "false", "null"].iter().find(|w| rest.starts_with(**w))?.len();
            }
        }
        self.depth -= 1;
        Some(())
    }

    fn object(&mut self) -> Option<Vec<(&'a str, &'a str)>> {
        let mut members = Vec::new();
        if !self.skip(b'{') {
            return None;
        }
        self.space();
        if self.skip(b'}') {
            return Some(members);
        }
        loop {
            self.space();
            let start = self.at;
            self.string()?;
            let name = &self.text[start..self.at];
            self.space();
            if !self.skip(b':') {
                return None;
            }
            self.space();
            let start = self.at;
            self.value()?;
            members.push((name, &self.text[start..self.at]));
            self.space();
            if self.skip(b'}') {
                return Some(members);
            }
            if !self.skip(b',') {
                return None;
            }
        }
    }

    fn array(&mut self) -> Option<()> {
        self.skip(b'[');
        self.space();
        if self.skip(b']') {
            return Some(());
        }
        loop {
            self.space();
            self.value()?;
            self.space();
            if self.skip(b']') {
                return Some(());
            }
            if !self.skip(b',') {
                return None;
            }
        }
    }

    fn string(&mut self) -> Option<()> {
        if !self.skip(b'"') {
            return None;
        }
        loop {
            let byte = self.next()?;
            self.at += 1;
            match byte {
                b'"' => return Some(()),
                b'\\' => {
                    let escaped = self.next()?;
                    self.at += 1;
                    match escaped {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            let digits = self.text.as_bytes().get(self.at..self.at + 4)?;
                            if !digits.iter().all(u8::is_ascii_hexdigit) {
                                return None;
                            }
                            self.at += 4;
                        }
                        _ => return None,
                    }
                }
                0..0x20 => return None,
                _ => {}
            }
        }
    }

    fn number(&mut self) -> Option<()> {
        self.skip(b'-');
        if !self.skip(b'0') {
            self.digits()?;
        }
        if self.skip(b'.') {
            self.digits()?;
        }
        if self.skip(b'e') || self.skip(b'E') {
            let _ = self.skip(b'+') || self.skip(b'-');
            self.digits()?;
        }
        Some(())
    }

    fn digits(&mut self) -> Option<()> {
        let start = self.at;
        while self.next().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        (self.at > start).then_some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGIN: Login = Login { folder: "f", file: "a", field: "k", welcomed: ("", "") };

    /// Each text of up to six parts: what is shared is always a part of the text that is
    /// an object, and putting it in any other text gives it back with nothing lost.
    #[test]
    fn only_the_login_is_shared_and_nothing_else_is_lost() {
        const PARTS: [&str; 9] = ["{", "}", "\"k\"", "\"x\"", ":", ",", "[", "]", "1"];
        let mut texts = vec![String::new()];
        let (mut logins, mut objects) = (vec!["{}".to_string()], 0);
        for _ in 0..6 {
            texts =
                texts.iter().flat_map(|t| PARTS.iter().map(move |p| format!("{t}{p}"))).collect();
            for text in &texts {
                let Some(before) = members(text) else {
                    assert_eq!(LOGIN.read(text), None);
                    continue;
                };
                objects += 1;
                if let Some(login) = LOGIN.read(text) {
                    assert!(members(login).is_some() && text.contains(login), "{text}");
                    logins.push(login.to_string());
                }
                for login in [&logins[0], logins.last().unwrap(), &"{\"k\":{}}".to_string()] {
                    let written = LOGIN.write(text, login);
                    assert_eq!(LOGIN.read(&written), Some(login.as_str()), "{text}");
                    let others = |all: Vec<(&str, &str)>| -> Vec<(String, String)> {
                        let others = all.into_iter().filter(|(name, _)| *name != "\"k\"");
                        others.map(|(name, value)| (name.into(), value.into())).collect()
                    };
                    assert_eq!(others(members(&written).unwrap()), others(before.clone()));
                }
            }
        }
        assert!(objects > 5 && logins.len() > 1, "{objects} {}", logins.len());
    }

    #[test]
    fn reads_a_login_as_claude_writes_it() {
        let text = "{ \"mcpOAuth\": {\"a\": 1},\n \"k\": {\"t\": \"x\\\"}\\u00e9é\", \"e\": -1.5e+3, \
                    \"s\": [\"a\", null, true]} }\n";
        assert_eq!(LOGIN.read(text).unwrap().len(), text.len() - 33);
        // Of two with one name, the agents count the last.
        assert_eq!(LOGIN.read("{\"k\":{\"a\":1},\"k\":{}}"), Some("{}"));
        assert!(LOGIN.write(text, "{}").contains("\"mcpOAuth\":{\"a\": 1}"));
        assert_eq!(LOGIN.read(&format!("{{\"k\":{}{}}}", "[".repeat(99), "]".repeat(99))), None);
    }

    /// Two projects, whose agents renew their login, in every order of eight steps. fsb
    /// looks and writes under a lock, but an agent can renew its login between the two, and
    /// fsb can be killed before it writes. Not tried is a kill between its two writes: if another
    /// project then renews the login, the user has to sign in again.
    #[test]
    fn all_projects_end_with_a_login_that_was_not_used_up() {
        const STEPS: u32 = 8;
        #[derive(Clone, Copy, Default)]
        struct Project {
            last: u32,
            home: u32,
        }
        let look = |project: Project, shared: u32| {
            let texts = [project.last, project.home, shared].map(|login| login.to_string());
            sync(Some(&texts[0]), Some(&texts[1]), Some(&texts[2]))
        };
        let write = |what: Sync, seen: Project, project: &mut Project, shared: &mut u32| {
            match what {
                Sync::Share => *shared = seen.home,
                Sync::Take => project.home = *shared,
                Sync::Nothing if seen.home != *shared => return,
                Sync::Nothing => {}
            }
            project.last = *shared;
        };
        let mut renewed_twice = 0;
        for code in 0..5u32.pow(STEPS) {
            for killed in [false, true] {
                let (mut projects, mut shared) = ([Project::default(); 2], 0);
                // For each login, the one that it was renewed from.
                let mut from = vec![0];
                let renew = |project: &mut Project, from: &mut Vec<u32>| {
                    if from.len() < 4 {
                        from.push(project.home);
                        project.home = from.len() as u32 - 1;
                    }
                };
                for step in 0..STEPS {
                    let turn = code / 5u32.pow(step) % 5;
                    let project = &mut projects[(turn % 2) as usize];
                    let seen = *project;
                    match turn {
                        0 | 1 => write(look(seen, shared), seen, project, &mut shared),
                        2 | 3 => renew(project, &mut from),
                        _ => {
                            let what = look(seen, shared);
                            renew(project, &mut from);
                            if !killed {
                                write(what, seen, project, &mut shared);
                            }
                        }
                    }
                }
                for _ in 0..3 {
                    for project in &mut projects {
                        write(look(*project, shared), *project, project, &mut shared);
                    }
                }
                let case = format!("{code} {killed}");
                assert!(projects.iter().all(|project| project.home == shared), "{case}");
                // The service takes a login to renew only once.
                assert!(!from[1..].contains(&shared), "{case}: {shared} {from:?}");
                renewed_twice += u32::from(from.len() > 2);
            }
        }
        assert!(renewed_twice > 1000);
    }

    #[test]
    fn signing_out_lasts_for_the_run() {
        assert_eq!(sync(Some("a"), None, Some("a")), Sync::Nothing);
        assert_eq!(sync(Some("a"), None, Some("b")), Sync::Nothing);
        assert_eq!(sync(None, None, Some("a")), Sync::Take);
        assert_eq!(sync(None, Some("a"), None), Sync::Share);
    }
}
