//! 临时密码只在内存生成。长期密码与访问模式由登录会话向服务器读写。
use super::{i18n::Strings, password};
use peerdesk_core::auth::Auth;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Temporary,
    Security,
    Both,
}

pub(super) struct Access {
    pub mode: Mode,
    temporary: String,
    security: String,
}

fn acceptable_text(secret: &str) -> bool {
    (10..=128).contains(&secret.chars().count())
        && !secret.trim().is_empty()
        && !secret.chars().any(char::is_control)
}

fn valid(secret: &str) -> bool {
    acceptable_text(secret) && super::account::persistent_password(secret)
}

impl Access {
    pub fn from_server(record: Option<&str>) -> Result<Self, String> {
        let (mode, security) = match record {
            None | Some("temporary") => (Mode::Temporary, ""),
            Some(v) => match v.split_once('\n') {
                Some(("security", secret)) if valid(secret) => (Mode::Security, secret),
                Some(("both", secret)) if valid(secret) => (Mode::Both, secret),
                _ => return Err("Invalid host access record".into()),
            },
        };
        Ok(Self {
            mode,
            temporary: if mode == Mode::Security {
                String::new()
            } else {
                password::generate()?
            },
            security: security.to_owned(),
        })
    }
    pub fn record(&self, editor: &Editor, s: &Strings) -> Result<String, &'static str> {
        editor.validate(self.mode != Mode::Temporary, s)?;
        let secret = if editor.secret.is_empty() {
            &self.security
        } else {
            &editor.secret
        };
        Ok(match editor.mode {
            Mode::Temporary => "temporary".into(),
            Mode::Security => format!("security\n{secret}"),
            Mode::Both => format!("both\n{secret}"),
        })
    }

    pub fn temporary(&self) -> Option<&str> {
        (self.mode != Mode::Security).then_some(&self.temporary)
    }

    pub fn renew(&mut self) -> Result<(), String> {
        if self.mode != Mode::Security {
            self.temporary = password::generate()?;
        }
        Ok(())
    }

    pub fn self_password(&self) -> &str {
        self.temporary().unwrap_or(&self.security)
    }

    pub fn auth(&self) -> Auth {
        match self.mode {
            Mode::Both => Auth::Either {
                temporary: self.temporary.clone(),
                security: self.security.clone(),
            },
            Mode::Temporary | Mode::Security => Auth::Password(self.self_password().into()),
        }
    }
}

pub(super) struct Editor {
    pub mode: Mode,
    pub secret: String,
    pub confirm: String,
    pub error: Option<String>,
}

impl Editor {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            secret: String::new(),
            confirm: String::new(),
            error: None,
        }
    }

    pub fn validate(&self, has_secret: bool, s: &Strings) -> Result<(), &'static str> {
        if self.mode == Mode::Temporary
            || (has_secret && self.secret.is_empty() && self.confirm.is_empty())
        {
            return Ok(());
        }
        if !acceptable_text(&self.secret) {
            return Err(s.security_length);
        }
        if !super::account::persistent_password(&self.secret) {
            return Err(s.security_reserved);
        }
        if self.secret != self.confirm {
            return Err(s.security_mismatch);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::ZH;
    #[test]
    fn only_confirmed_remote_settings_enable_permanent_access() {
        let first = Access::from_server(None).unwrap();
        let second = Access::from_server(None).unwrap();
        assert_ne!(first.temporary(), second.temporary());
        let mut editor = Editor::new(Mode::Both);
        editor.secret = "new-long-password".into();
        editor.confirm = editor.secret.clone();
        let record = first.record(&editor, &ZH).unwrap();
        assert_eq!(first.mode, Mode::Temporary);
        assert!(!record.contains(first.self_password()));
        let mut restored = Access::from_server(Some(&record)).unwrap();
        assert!(matches!(restored.auth(),Auth::Either{security,..} if security==editor.secret));
        let before = restored.self_password().to_string();
        restored.renew().unwrap();
        assert_ne!(restored.temporary(), Some(before.as_str()));
        let keep = restored.record(&Editor::new(Mode::Security), &ZH).unwrap();
        let permanent = Access::from_server(Some(&keep)).unwrap();
        assert!(permanent.temporary().is_none());
        assert_eq!(permanent.self_password(), editor.secret);
        let clear = permanent
            .record(&Editor::new(Mode::Temporary), &ZH)
            .unwrap();
        assert_eq!(clear, "temporary");
        assert_eq!(
            Access::from_server(Some(&clear)).unwrap().mode,
            Mode::Temporary
        );
        for bad in [
            "",
            "temporary\n12345678",
            "security\nshort",
            "both\n1234567890\n",
            "garbage\nprivate-long-secret",
        ] {
            assert!(Access::from_server(Some(bad)).is_err());
        }
    }
    #[test]
    fn invalid_security_password_cannot_replace_working_access() {
        let mut editor = Editor::new(Mode::Both);
        assert_eq!(editor.validate(false, &ZH), Err(ZH.security_length));
        editor.secret = "           ".into();
        assert_eq!(editor.validate(false, &ZH), Err(ZH.security_length));
        editor.secret = "12345678".into();
        assert_eq!(editor.validate(false, &ZH), Err(ZH.security_length));
        editor.secret = "ABCDEFGH23".into();
        let message = editor.validate(false, &ZH).unwrap_err();
        assert!(message.contains("临时密码"), "{message}");
        editor.secret = "this is long enough".into();
        assert_eq!(editor.validate(false, &ZH), Err(ZH.security_mismatch));
        editor.confirm.clone_from(&editor.secret);
        assert!(editor.validate(false, &ZH).is_ok());
        assert!(Editor::new(Mode::Security).validate(true, &ZH).is_ok());
        assert!(Editor::new(Mode::Temporary).validate(false, &ZH).is_ok());
    }
}
