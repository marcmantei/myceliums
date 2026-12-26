//! Events by their name: `emitter.on("user.created", welcome)` and
//! `emitter.emit("user.created", user)`.
//!
//! The name is all that connects the two sides, so it has to tell: a name of
//! one word (`data`, `close`, `change`) can be the event of any object and
//! counts for nothing.

use super::{is_handler, Call, NameUse, Registered};
use crate::leads_to::How;
use crate::parser::{CallReference, SourceParser};

/// Words that register a listener for the event they are given.
const LISTENS: &[&str] = &[
    "addeventlistener",
    "addlistener",
    "listen",
    "on",
    "once",
    "prependlistener",
    "subscribe",
];

/// Words that send the event they are given.
const SENDS: &[&str] = &[
    "broadcast",
    "dispatch",
    "emit",
    "emitasync",
    "event",
    "fire",
    "instrument",
    "publish",
    "publishevent",
    "send",
    "trigger",
];

impl SourceParser {
    /// Notes the listener that `call` registers in `found`, or the event that
    /// it sends in `uses`: a use that names nothing.
    pub(super) fn note_event(
        &self,
        call: &Call,
        line: u32,
        source: &[u8],
        found: &mut Vec<Registered>,
        uses: &mut Vec<NameUse>,
    ) {
        let Some(first) = call.args.first() else {
            return;
        };
        let word = call.word.to_ascii_lowercase();
        let receiver = call.receiver.map(|of| self.name_text(of, source));
        let object = receiver.and_then(|of| of.rsplit('.').next());
        let answers = word == "handle" && object == Some("ipcMain");
        let listens = answers || LISTENS.contains(&word.as_str()) && call.receiver.is_some();
        let named = self
            .literal(*first, source)
            .filter(|event| is_telling(event))
            .map(|event| match process_told(object, listens) {
                Some(process) => format!("{event} in {process}"),
                None => event.to_string(),
            });
        if let (true, Some(event)) = (listens, &named) {
            let is_given = call.args.last().is_some_and(|last| is_handler(*last));
            if call.args.len() > 1 && is_given {
                let args = &call.args[1..];
                found.extend(Registered::by_arguments(
                    event.clone(),
                    How::Event,
                    args,
                    line,
                ));
            }
            return;
        }
        let asks = word == "invoke" && object == Some("ipcRenderer");
        if !asks && !SENDS.contains(&word.as_str()) {
            return;
        }
        // Spring's `publishEvent(new UserCreated(user))`: the class names it.
        let made = || {
            let is_made = matches!(
                first.kind(),
                "object_creation_expression" | "new_expression"
            );
            let class = ["type", "constructor"]
                .iter()
                .find_map(|field| first.child_by_field_name(field))
                .or_else(|| first.named_child(0))
                .filter(|_| is_made && word != "send")?;
            let class = self.node_text(class, source).split('<').next()?;
            class.rsplit(['.', '\\']).next().map(str::to_string)
        };
        if let Some(event) = named.or_else(made) {
            uses.push(NameUse {
                name: CallReference {
                    caller_name: event,
                    line,
                    ..CallReference::default()
                },
                how: How::Event,
            });
        }
    }
}

/// The process of an Electron application that a message is for: `object`
/// listens in it, or sends to the other one. A message of the same name on an
/// emitter inside one process is another event.
fn process_told(object: Option<&str>, listens: bool) -> Option<&'static str> {
    match (object?, listens) {
        ("ipcMain", true) | ("ipcRenderer", false) => Some("ipcMain"),
        ("ipcRenderer", true) | ("webContents" | "sender", false) => Some("ipcRenderer"),
        _ => None,
    }
}

/// Whether an event's name has more than one word: `user.created`,
/// `order:paid`, `userCreated`.
pub(super) fn is_telling(event: &str) -> bool {
    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '/');
    let mut words = event
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let has_hump = || {
        let letters = event.as_bytes();
        letters
            .windows(2)
            .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase())
    };
    event.chars().all(is_name) && (words.nth(1).is_some() || has_hump())
}
