//! The kind of file that samples are written to (issue #133).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileContainer {
    /// .sigmf-data + .sigmf-meta
    #[default]
    SigMf,
    /// Bare samples; the name carries the rate and the frequency.
    Raw,
    /// A BLUE file (X-Midas, NeXtMidas, REDHAWK): .tmp
    Blue,
}

impl FileContainer {
    pub const ALL: [FileContainer; 3] = [Self::SigMf, Self::Raw, Self::Blue];
    pub const CHOICES: &'static str = "sigmf|raw|blue";

    /// The name in options and the configuration file.
    pub fn name(self) -> &'static str {
        match self {
            Self::SigMf => "sigmf",
            Self::Raw => "raw",
            Self::Blue => "blue",
        }
    }
    /// The name shown to people.
    pub fn label(self) -> &'static str {
        match self {
            Self::SigMf => "SigMF",
            Self::Raw => "raw",
            Self::Blue => "BLUE",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == s)
    }
}

/// How a BLUE file is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlueLayout {
    /// Type 1000: one stream of samples.
    #[default]
    Stream,
    /// Type 2000: the same stream in frames of this many samples.
    Frames(i32),
}

impl BlueLayout {
    pub const MAX_FRAME: i32 = 1 << 24;
}

#[cfg(test)]
#[test]
fn names() {
    let names: Vec<_> = FileContainer::ALL.iter().map(|c| c.name()).collect();
    assert_eq!(names.join("|"), FileContainer::CHOICES);
    assert_eq!(FileContainer::parse("blue"), Some(FileContainer::Blue));
    assert_eq!(FileContainer::parse("BLUE"), None);
}
