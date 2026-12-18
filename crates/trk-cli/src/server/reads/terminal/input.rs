use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{End, Result};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Input {
    Key(KeyEvent),
    Paste(String),
    Resize { cols: u16, rows: u16 },
    Release,
    Detach,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    #[default]
    Press,
    Repeat,
    Release,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeyEvent {
    key: String,
    text: String,
    unshifted_codepoint: u32,
    #[serde(default)]
    action: Action,
    #[serde(default)]
    shift: bool,
    #[serde(default)]
    ctrl: bool,
    #[serde(default)]
    alt: bool,
}

impl KeyEvent {
    fn valid(&self) -> bool {
        let name = self.key.as_str();
        let printable = matches!(name.as_bytes(), [b'k', b'e', b'y', b'_', b'a'..=b'z'])
            || matches!(
                name.as_bytes(),
                [b'd', b'i', b'g', b'i', b't', b'_', b'0'..=b'9']
            )
            || matches!(
                name,
                "unidentified"
                    | "space"
                    | "backquote"
                    | "backslash"
                    | "bracket_left"
                    | "bracket_right"
                    | "comma"
                    | "equal"
                    | "minus"
                    | "period"
                    | "quote"
                    | "semicolon"
                    | "slash"
            );
        if printable {
            return self.text.len() <= 64
                && !self.text.chars().any(char::is_control)
                && (self.unshifted_codepoint == 0
                    || char::from_u32(self.unshifted_codepoint).is_some_and(|c| !c.is_control()));
        }
        self.text.is_empty()
            && self.unshifted_codepoint == 0
            && (matches!(
                name,
                "arrow_down"
                    | "arrow_up"
                    | "arrow_left"
                    | "arrow_right"
                    | "backspace"
                    | "enter"
                    | "escape"
                    | "tab"
                    | "delete"
                    | "end"
                    | "home"
                    | "insert"
                    | "page_down"
                    | "page_up"
            ) || matches!(
                name.as_bytes(),
                [b'f', b'1'..=b'9'] | [b'f', b'1', b'0'..=b'9'] | [b'f', b'2', b'0'..=b'5']
            ))
    }

    fn payload(self) -> Value {
        let mut mods = Vec::new();
        if self.shift {
            mods.push("shift");
        }
        if self.ctrl {
            mods.push("ctrl");
        }
        if self.alt {
            mods.push("alt");
        }
        let consumed = if self.shift && !self.text.is_empty() {
            "shift"
        } else {
            ""
        };
        json!({"action":self.action,"key":self.key,"text":self.text,"unshifted_codepoint":self.unshifted_codepoint,
            "mods":mods.join("+"),"consumed_mods":consumed,"composing":false})
    }
}

impl Input {
    pub(super) fn parse(text: &str) -> Result<Self> {
        let input = serde_json::from_str(text).map_err(|_| End::Input)?;
        let valid = match &input {
            Self::Key(key) => key.valid(),
            Self::Paste(text) => (1..=16384).contains(&text.len()) && !text.contains('\0'),
            Self::Resize { cols, rows } => (2..=500).contains(cols) && (2..=250).contains(rows),
            Self::Release | Self::Detach => true,
        };
        valid.then_some(input).ok_or(End::Input)
    }

    pub(super) fn is_activity(&self) -> bool {
        match self {
            Self::Key(key) => !matches!(key.action, Action::Release),
            Self::Paste(_) => true,
            Self::Resize { .. } | Self::Release | Self::Detach => false,
        }
    }

    pub(super) fn event(self) -> Value {
        match self {
            Self::Key(key) => json!({"type":"key","payload":key.payload()}),
            Self::Paste(text) => json!({"type":"paste","payload":{"text":text}}),
            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_rpc_targets_unbounded_input_and_untyped_keys() {
        for bad in [
            json!({"key":{"key":"key_a","text":"a","unshifted_codepoint":97,"block_id":"other"}}),
            json!({"key":{"key":"pane.split","text":"","unshifted_codepoint":0}}),
            json!({"key":{"key":"enter","text":"command","unshifted_codepoint":0}}),
            json!({"key":{"key":"key_a","text":"\u{1b}","unshifted_codepoint":97}}),
            json!({"resize":{"cols":80,"rows":25,"block_ids":[]}}),
            json!({"resize":{"cols":501,"rows":25}}),
            json!({"resize":{"cols":80,"rows":0}}),
            json!({"paste":"a".repeat(16385)}),
            json!({"method":"session.attach"}),
        ] {
            assert!(Input::parse(&bad.to_string()).is_err());
        }
    }

    #[test]
    fn only_key_presses_repeats_and_paste_renew_terminal_sessions() {
        let key = |action| json!({"key":{"key":"key_a","text":"","unshifted_codepoint":97,"action":action}});
        for (frame, activity) in [
            (key("press"), true),
            (key("repeat"), true),
            (key("release"), false),
            (json!({"paste":"a"}), true),
            (json!({"resize":{"cols":80,"rows":25}}), false),
            (json!("release"), false),
            (json!("detach"), false),
        ] {
            assert_eq!(
                Input::parse(&frame.to_string()).unwrap().is_activity(),
                activity
            );
        }
    }
}
