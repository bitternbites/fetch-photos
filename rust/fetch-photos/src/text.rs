//! Words for the app to show. The core sends a key and its arguments instead
//! of sentences, and the app looks the key up in the user's language.

use std::fmt;

use serde::Serialize;

/// Builds a [`Text`] from a key and arguments that convert into [`Arg`].
#[macro_export]
macro_rules! text {
    ($key:literal $(, $arg:expr)* $(,)?) => {
        $crate::text::Text {
            key: $key,
            args: vec![$($crate::text::Arg::from($arg)),*],
        }
    };
}

/// A message named by `key`, with `args` filled in by position. An empty key
/// shows nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Text {
    pub key: &'static str,
    pub args: Vec<Arg>,
}

/// One argument: another message, or words shown as they are, such as a file
/// name, a number or a system error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Arg {
    Text(Text),
    Plain(String),
}

impl Text {
    pub fn is_empty(&self) -> bool {
        self.key.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Text::default();
    }

    /// Tells whether this message or one of its arguments is `key`.
    pub fn has(&self, key: &str) -> bool {
        self.key == key
            || self.args.iter().any(|a| match a {
                Arg::Text(t) => t.has(key),
                Arg::Plain(_) => false,
            })
    }
}

/// Writes the key and arguments, for logs and the command line.
impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key)?;
        if self.args.is_empty() {
            return Ok(());
        }
        f.write_str("(")?;
        for (i, a) in self.args.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            match a {
                Arg::Text(t) => write!(f, "{t}")?,
                Arg::Plain(s) => f.write_str(s)?,
            }
        }
        f.write_str(")")
    }
}

impl From<Text> for Arg {
    fn from(t: Text) -> Arg {
        Arg::Text(t)
    }
}

impl From<&Text> for Arg {
    fn from(t: &Text) -> Arg {
        Arg::Text(t.clone())
    }
}

impl From<String> for Arg {
    fn from(s: String) -> Arg {
        Arg::Plain(s)
    }
}

impl From<&String> for Arg {
    fn from(s: &String) -> Arg {
        Arg::Plain(s.clone())
    }
}

impl From<&str> for Arg {
    fn from(s: &str) -> Arg {
        Arg::Plain(s.into())
    }
}

macro_rules! plain_numbers {
    ($($t:ty),*) => {
        $(impl From<$t> for Arg {
            fn from(n: $t) -> Arg {
                Arg::Plain(n.to_string())
            }
        })*
    };
}

plain_numbers!(u8, u32, u64, usize);

#[cfg(test)]
mod tests {
    #[test]
    fn text_serialized_with_nested_arguments() {
        let t = text!("download_failed", "A.JPG", text!("link_lost", "reset"));
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"key":"download_failed","args":["A.JPG",{"key":"link_lost","args":["reset"]}]}"#
        );
        assert!(t.has("link_lost") && !t.has("open_failed"));
        assert_eq!(t.to_string(), "download_failed(A.JPG, link_lost(reset))");
    }
}
