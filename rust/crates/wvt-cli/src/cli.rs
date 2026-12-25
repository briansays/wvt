//! A table-driven command-line parser. Each option has its names, the name of its value,
//! its help text and a handler in one place; --help is made from the same table.
use std::ffi::{OsStr, OsString};

use bstr::{BStr, BString};
use wvt_common::os::from_path;

/// Where the help text of each option starts.
const HELP_COLUMN: usize = 23;

/// Gets the value of the option (empty for a flag). The error text is for the log.
pub type Handler<T> = Box<dyn Fn(&mut T, &BStr) -> Result<(), String>>;

struct Opt<T> {
    short: &'static str,
    long: &'static str,
    /// The name of the value in the help; empty for a flag.
    arg: &'static str,
    help: String,
    handler: Option<Handler<T>>,
    stops: bool,
}
pub struct Cli<T> {
    sections: Vec<(&'static str, Vec<Opt<T>>)>,
    epilogue: &'static str,
}

pub fn bytes(a: &OsStr) -> BString {
    from_path(a.as_ref())
}

impl<T> Cli<T> {
    pub fn new() -> Cli<T> {
        Cli { sections: Vec::new(), epilogue: "" }
    }
    /// Starts a new group of options in the help text.
    pub fn section(&mut self, title: &'static str) {
        self.sections.push((title, Vec::new()));
    }
    fn push(&mut self, o: Opt<T>) {
        self.sections.last_mut().expect("a section comes first").1.push(o);
    }
    /// An option: "-f, --format", or "--format" alone; `arg` is empty for a flag. A '\n' in
    /// the help starts an indented line.
    pub fn add(
        &mut self,
        names: &'static str,
        arg: &'static str,
        help: impl Into<String>,
        handler: impl Fn(&mut T, &BStr) -> Result<(), String> + 'static,
    ) {
        let (short, long) = names.split_once(", ").unwrap_or(("", names));
        self.push(Opt { short, long, arg, help: help.into(), handler: Some(Box::new(handler)), stops: false });
    }
    /// A flag that ends the parse: the options after it are not read.
    pub fn action(&mut self, names: &'static str, help: &'static str, set: impl Fn(&mut T) + 'static) {
        self.add(names, "", help, move |t, _| {
            set(t);
            Ok(())
        });
        self.sections.last_mut().and_then(|s| s.1.last_mut()).expect("just added").stops = true;
    }
    /// An option that another parser takes out first: help text only.
    pub fn note(&mut self, names: &'static str, arg: &'static str, help: &'static str) {
        let (short, long) = names.split_once(", ").unwrap_or(("", names));
        self.push(Opt { short, long, arg, help: help.into(), handler: None, stops: false });
    }
    pub fn epilogue(&mut self, text: &'static str) {
        self.epilogue = text;
    }

    fn options(&self) -> impl Iterator<Item = &Opt<T>> {
        self.sections.iter().flat_map(|s| &s.1)
    }

    /// Options run their handlers, in order; the other words are the result.
    pub fn parse(&self, args: &[OsString], t: &mut T) -> Result<Vec<BString>, String> {
        let mut positional = Vec::new();
        let mut args = args.iter().map(|a| bytes(a));
        while let Some(a) = args.next() {
            if !a.starts_with(b"-") {
                positional.push(a);
                continue;
            }
            let o = self.options().find(|o| a == o.long || (!o.short.is_empty() && a == o.short));
            let o = o.ok_or_else(|| format!("unknown option {a} (try --help)"))?;
            let value = if o.arg.is_empty() {
                BString::default()
            } else {
                args.next().ok_or_else(|| format!("{} needs a value", o.long))?
            };
            if let Some(h) = &o.handler {
                h(t, value.as_ref())?;
            }
            if o.stops {
                break;
            }
        }
        Ok(positional)
    }

    pub fn help(&self, header: &str) -> String {
        let mut h = header.to_string();
        for (title, options) in &self.sections {
            h += &format!("\n{title}\n");
            for o in options {
                let mut left = if o.short.is_empty() { " ".repeat(6) } else { format!("  {}, ", o.short) };
                left += o.long;
                if !o.arg.is_empty() {
                    left = left + " " + o.arg;
                }
                let pad = HELP_COLUMN.checked_sub(left.len()).filter(|n| *n > 1).unwrap_or(2);
                let text = o.help.replace('\n', &("\n".to_string() + &" ".repeat(HELP_COLUMN)));
                h += &format!("{left}{}{text}\n", " ".repeat(pad));
            }
        }
        if !self.epilogue.is_empty() {
            h = h + "\n" + self.epilogue;
        }
        h
    }

    /// The names that are in the table more than once (there must be none).
    #[cfg(test)]
    pub fn duplicates(&self) -> Vec<&'static str> {
        let mut n: Vec<_> = self.options().flat_map(|o| [o.short, o.long]).filter(|n| !n.is_empty()).collect();
        n.sort_unstable();
        n.windows(2).filter(|w| w[0] == w[1]).map(|w| w[0]).collect()
    }
}
