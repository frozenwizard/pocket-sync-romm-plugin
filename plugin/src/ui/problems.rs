//! Problems with files on the card, and with downloads kept on the computer, put into words in the
//! user's language.

use crate::card::{FileError, FormatProblem, IoProblem};

use super::{Key, Strings};

/// Why a file on the card can't be read or written, in words, such as `not valid JSON at line 3,
/// column 5`.
pub fn file_error(strings: &Strings, error: &FileError) -> String {
    let (problem, line, column) = match error {
        FileError::Io(problem) => return io_problem(strings, *problem),
        FileError::Format {
            problem,
            line,
            column,
        } => (problem, line.to_string(), column.to_string()),
    };
    let at_line = ("line", line.as_str());
    let at_column = ("column", column.as_str());
    match problem {
        FormatProblem::NotJson => strings.fill(Key::NotJson, &[at_line, at_column]),
        FormatProblem::EndsEarly => strings.fill(Key::EndsEarly, &[at_line, at_column]),
        FormatProblem::NotObject => strings.fill(Key::NotObject, &[at_line, at_column]),
        FormatProblem::Missing(field) => {
            strings.fill(Key::FieldMissing, &[("field", field), at_line, at_column])
        }
        FormatProblem::BadValue(field) => {
            strings.fill(Key::BadValue, &[("field", field), at_line, at_column])
        }
    }
}

/// Why reading or writing a file failed, in words.
fn io_problem(strings: &Strings, problem: IoProblem) -> String {
    let key = match problem {
        IoProblem::NotFound => Key::NotFound,
        IoProblem::NotAllowed => Key::NotAllowed,
        IoProblem::Full => Key::CardFull,
        IoProblem::ReadOnly => Key::CardReadOnly,
        IoProblem::Exists => Key::Exists,
        IoProblem::WrongSize => Key::WrongSizeWritten,
        IoProblem::Other(Some(code)) => {
            return strings.fill(Key::SystemError, &[("code", &code.to_string())]);
        }
        IoProblem::Other(None) => Key::UnknownError,
    };
    strings.get(key).into()
}

/// Why a download can't be kept in `host/tmp/` on the computer, in words. The card's own words,
/// such as `the card is full`, would point at the wrong disk.
pub fn staging_problem(strings: &Strings, problem: IoProblem) -> String {
    let key = match problem {
        IoProblem::Full => Key::ComputerFull,
        IoProblem::NotAllowed => Key::ComputerNotAllowed,
        IoProblem::Other(Some(code)) => {
            return strings.fill(Key::ComputerError, &[("code", &code.to_string())]);
        }
        IoProblem::NotFound
        | IoProblem::ReadOnly
        | IoProblem::Exists
        | IoProblem::WrongSize
        | IoProblem::Other(None) => Key::ComputerUnknownError,
    };
    strings.get(key).into()
}

/// Why a save can't be backed up in `host/backups/` on the computer, in words. The card's own
/// words, such as `the card is full`, would point at the wrong disk.
pub fn backup_problem(strings: &Strings, problem: IoProblem) -> String {
    let key = match problem {
        IoProblem::Full => Key::BackupFull,
        IoProblem::NotAllowed => Key::BackupNotAllowed,
        IoProblem::Other(Some(code)) => {
            return strings.fill(Key::BackupError, &[("code", &code.to_string())]);
        }
        IoProblem::NotFound
        | IoProblem::ReadOnly
        | IoProblem::Exists
        | IoProblem::WrongSize
        | IoProblem::Other(None) => Key::BackupUnknownError,
    };
    strings.get(key).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(problem: FormatProblem) -> FileError {
        FileError::Format {
            problem,
            line: 3,
            column: 5,
        }
    }

    #[test]
    fn each_problem_is_put_into_words() {
        let english = Strings::new("en");
        for (error, words) in [
            (
                at(FormatProblem::NotJson),
                "not valid JSON at line 3, column 5",
            ),
            (
                at(FormatProblem::EndsEarly),
                "the file ends early, at line 3, column 5",
            ),
            (
                at(FormatProblem::NotObject),
                "the file isn't a JSON object, at line 3, column 5",
            ),
            (
                at(FormatProblem::Missing("core.metadata".into())),
                "`core.metadata` is missing, at line 3, column 5",
            ),
            (
                at(FormatProblem::BadValue("schema".into())),
                "`schema` has a value RomM Sync can't use, at line 3, column 5",
            ),
            (
                FileError::Io(IoProblem::NotFound),
                "the file or folder isn't there",
            ),
            (
                FileError::Io(IoProblem::NotAllowed),
                "RomM Sync isn't allowed to read or write it",
            ),
            (FileError::Io(IoProblem::Full), "the card is full"),
            (
                FileError::Io(IoProblem::ReadOnly),
                "the card is read-only: if it's in an SD adapter, check the adapter's lock switch",
            ),
            (
                FileError::Io(IoProblem::WrongSize),
                "the copy on the card isn't the size it should be, so it wasn't kept",
            ),
            (
                FileError::Io(IoProblem::Other(Some(5))),
                "error 5 reading or writing the card",
            ),
            (
                FileError::Io(IoProblem::Other(None)),
                "an error reading or writing the card",
            ),
        ] {
            assert_eq!(file_error(&english, &error), words, "{error:?}");
        }
    }

    #[test]
    fn a_problem_backing_up_a_save_says_its_the_computers() {
        let english = Strings::new("en");
        for (problem, words) in [
            (IoProblem::Full, "this computer's disk is full"),
            (
                IoProblem::NotAllowed,
                "RomM Sync isn't allowed to write in its folder on this computer",
            ),
            (
                IoProblem::Other(Some(28)),
                "error 28 writing on this computer",
            ),
            (IoProblem::ReadOnly, "an error writing on this computer"),
        ] {
            assert_eq!(backup_problem(&english, problem), words, "{problem:?}");
        }
    }

    #[test]
    fn a_problem_keeping_a_download_says_its_the_computers() {
        let english = Strings::new("en");
        for (problem, words) in [
            (
                IoProblem::Full,
                "this computer's disk is full, so RomM Sync can't keep downloads on it",
            ),
            (
                IoProblem::NotAllowed,
                "RomM Sync isn't allowed to keep downloads in its folder on this computer",
            ),
            (
                IoProblem::Other(Some(28)),
                "error 28 keeping a download on this computer",
            ),
            (
                IoProblem::NotFound,
                "an error keeping a download on this computer",
            ),
        ] {
            assert_eq!(staging_problem(&english, problem), words, "{problem:?}");
        }
    }
}
