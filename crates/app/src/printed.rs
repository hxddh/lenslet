//! What a command printed, read for the AWS call whose error it ended with.
//! Every SDK words its errors with the operation's name, the error's code or
//! the request's id: nothing here guesses at anything else.

use crate::session::Call;

/// Errors a language raises for the code's own mistakes: no call's.
const OWN: &[&str] = &[
    "ArgumentError",
    "ArithmeticException",
    "ArrayIndexOutOfBoundsException",
    "AssertionError",
    "AttributeError",
    "ClassCastException",
    "FrozenError",
    "ImportError",
    "IndexError",
    "IndexOutOfBoundsException",
    "InvalidCastException",
    "KeyError",
    "KeyNotFoundException",
    "ModuleNotFoundError",
    "NameError",
    "NoMethodError",
    "NoSuchElementException",
    "NullPointerException",
    "NullReferenceException",
    "NumberFormatException",
    "RangeError",
    "RecursionError",
    "ReferenceError",
    "SyntaxError",
    "TypeError",
    "UnboundLocalError",
    "ZeroDivisionError",
];

/// Whether `code` is an error of the code's own making.
pub fn own_type(code: &str) -> bool {
    // (Java and .NET say the package too.)
    OWN.contains(&code.rsplit('.').next().unwrap_or(code))
}

/// The mistake of the code's own a line says a program ended with:
/// `TypeError: …`, Ruby's `a.rb:9:in 'price': … (NoMethodError)`, `Exception
/// in thread "main" java.lang.NullPointerException: …`.
fn ended_of_own(line: &str) -> bool {
    let line = ["Uncaught ", "Unhandled exception. "]
        .iter()
        .find_map(|start| line.strip_prefix(start))
        .or_else(|| {
            let (_, rest) = line
                .strip_prefix("Exception in thread \"")?
                .split_once("\" ")?;
            Some(rest)
        })
        .unwrap_or(line);
    let named = line.split([':', ' ']).next().unwrap_or(line);
    let ruby = || {
        let (before, kind) = line.strip_suffix(')')?.rsplit_once(" (")?;
        Some(before.contains(":in ") && own_type(kind))
    };
    line.starts_with("panic: ")
        // (Java says no more where there is no message.)
        || (own_type(named) && (line.contains(':') || named.contains('.')))
        || ruby().unwrap_or(false)
}

/// What a command printed last: from its last traceback on.
pub fn ending(text: &str) -> &str {
    &text[text.rfind("Traceback (most recent call last)").unwrap_or(0)..]
}

/// `text` with each run of blanks one space, as the output is kept.
fn squeezed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Where `text` last has the request ID of `c`: it is that call and no other.
fn by_id(text: &str, c: &Call) -> Option<usize> {
    c.request_id
        .as_deref()
        .filter(|id| id.len() >= 8 && id.chars().any(|c| c.is_ascii_alphanumeric() && c != '0'))
        .and_then(|id| text.rfind(id))
}

/// Whether `text` tells `c` from every other call.
pub fn identified(text: &str, c: &Call) -> bool {
    by_id(text, c).is_some()
}

/// Where `text` last names the failed call `c`, if it does.
pub fn named(text: &str, c: &Call) -> Option<usize> {
    let by_id = by_id(text, c);
    let (code, message) = match &c.failure {
        Some(f) => (f.code.as_str(), f.message.as_deref().unwrap_or_default()),
        None => ("", ""),
    };
    let code = code.rsplit('#').next().unwrap_or(code);
    let message = squeezed(message.lines().next().unwrap_or_default());
    let start: String = message.chars().take(60).collect();
    // Python's: `(Code) when calling the PutItem operation (reached max
    // retries: 4): message`. A HEAD's answer has no code but its status.
    let mut by_name = None;
    let status = c.status.to_string();
    let phrase = format!(" when calling the {} operation", c.operation);
    for (at, _) in text.match_indices(&phrase) {
        let before = text[..at]
            .strip_suffix(')')
            .and_then(|t| t.rsplit('(').next());
        let after = &text[at + phrase.len()..];
        let after = after
            .strip_prefix(" (reached max retries: ")
            .and_then(|t| t.split_once(')'))
            .map_or(after, |(_, rest)| rest);
        // (A service may have an older name for the code: the message is the
        // surer of the two.)
        let same = if start.len() < 8 {
            before.is_some_and(|said| said == code || said == status)
        } else {
            after
                .strip_prefix(": ")
                .is_some_and(|m| m.starts_with(&start))
        };
        if same {
            by_name = Some(at);
        }
    }
    // JavaScript's, Go's, Java's: `Code: message`.
    // (JavaScript has words of its own for an answer without a message.)
    // PHP's: `Code (client): message`.
    let by_code = match () {
        () if code.is_empty() => None,
        () if start.len() >= 8 => ["", " (client)", " (server)"]
            .iter()
            .filter_map(|side| text.rfind(&format!("{code}{side}: {start}")))
            .max(),
        () if start.is_empty() => text.rfind(&format!("{code}: UnknownError")),
        () => None,
    };
    // Ruby's: `a.rb:3:in 'save': message (Aws::DynamoDB::Errors::Code)`. It
    // may have an older name for the code: the message is the surer.
    const RUBY: &str = " (Aws::";
    let by_class = match start.is_empty() {
        true if code.is_empty() => None,
        true => text.rfind(&format!("::Errors::{code})")),
        false => text
            .match_indices(&start)
            .filter(|(at, _)| {
                let line = text[*at..].lines().next().unwrap_or_default();
                line.split_once(RUBY)
                    .is_some_and(|(_, class)| class.contains("::Errors::"))
            })
            .map(|(at, _)| at)
            .last(),
    };
    // The message alone, as code prints it that leaves out the rest.
    let alone = || {
        text.rmatch_indices(&start)
            .map(|(at, _)| at)
            .find(|at| !of_another(&text[..*at]))
    };
    let alone = (start.len() >= 16).then(alone).flatten();
    // A service the emulator does not have answers in no SDK's terms: the
    // SDK shows the answer itself.
    // (Up to a quote, which it may show escaped.)
    let start = start.split('\'').next().unwrap_or_default();
    let by_message = (c.unsupported && start.len() >= 20)
        .then(|| text.rfind(start))
        .flatten();
    by_id
        .max(alone)
        .max(by_name)
        .max(by_code)
        .max(by_class)
        .max(by_message)
        .max(by_status(text, c))
}

/// Whether `before` a message is the code or the operation of a call: another
/// one's, as the call's own are looked for by themselves.
fn of_another(before: &str) -> bool {
    let Some(before) = before.trim_end().strip_suffix(':') else {
        return false;
    };
    if before.ends_with(" operation")
        || before.ends_with("(client)")
        || before.ends_with("(server)")
    {
        return true;
    }
    let line = before.lines().last().unwrap_or_default();
    if line.contains(" operation (reached max retries: ") && line.ends_with(')') {
        return true;
    }
    let (rest, name) = before
        .rsplit_once(char::is_whitespace)
        .unwrap_or(("", before));
    name.chars().all(char::is_alphanumeric)
        && name.chars().filter(|c| c.is_uppercase()).count() > 1
        // (An error of the program's own, around the call's.)
        && !name.ends_with("Error")
        && !rest.ends_with("Uncaught")
}

/// Where `text` last says a plain HTTP request (a presigned URL's) was
/// answered as `c` was, in the words of the clients that say it.
fn by_status(text: &str, c: &Call) -> Option<usize> {
    let sdk = |client: &str| {
        ["AWS ", "boto", "Terraform"]
            .iter()
            .any(|name| client.starts_with(name))
    };
    if c.status < 400 || c.service == "execute-api" || c.client.as_deref().is_none_or(sdk) {
        return None;
    }
    let status = c.status;
    [
        // urllib, requests (either kind), httpx, curl.
        format!("HTTP Error {status}: "),
        format!("{status} Client Error: "),
        format!("{status} Server Error: "),
        format!("error '{status} "),
        format!("returned error: {status}"),
    ]
    .iter()
    .filter_map(|said| text.rfind(said))
    .max()
}

/// Whether a test died of a mistake of its own (an assertion that did not
/// hold), rather than of an error raised on purpose.
pub fn own_mistake(said: &str) -> bool {
    said.lines().any(|line| {
        let name = line.split([':', ' ']).next().unwrap_or(line);
        own_type(name)
    })
}

/// Whether an error no call accounts for was printed after `from`: a
/// traceback that does not come of the one before it, or a mistake the
/// runtime names at the start of a line.
pub fn own_error(text: &str, from: usize) -> bool {
    const TRACEBACK: &str = "Traceback (most recent call last)";
    let after = &text[from..];
    let traceback = after.match_indices(TRACEBACK).any(|(at, _)| {
        let before = text[..from + at].trim_end();
        let chained = before.ends_with("another exception occurred:")
            || before.ends_with("direct cause of the following exception:");
        // The next test's: `ERROR: test_b` over a rule, not a later error.
        let another = from > 0 && before.ends_with("-----");
        // A waiter gives up in its own name: its last call is what failed.
        let waiter = after[at..].contains(".WaiterError: ");
        !chained && !another && !waiter
    });
    traceback || after.lines().skip(usize::from(from > 0)).any(ended_of_own)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Failure;

    fn call(operation: &str, code: &str, message: &str) -> Call {
        Call {
            operation: operation.into(),
            status: 400,
            request_id: Some("8f1c2d3e-aaaa".into()),
            failure: Some(Failure {
                code: code.into(),
                message: Some(message.into()),
                hint: None,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn finds_the_call_an_error_names() {
        let put = call(
            "PutItem",
            "ResourceNotFoundException",
            "Requested resource not found",
        );
        for text in [
            "botocore.errorfactory.ResourceNotFoundException: An error occurred (ResourceNotFoundException) when calling the PutItem operation: Requested resource not found",
            "An error occurred (ResourceNotFoundException) when calling the PutItem operation (reached max retries: 2): Requested resource not found",
            "ResourceNotFoundException: Requested resource not found\n at de_Error",
            "operation error DynamoDB: PutItem, StatusCode: 400, RequestID: 8f1c2d3e-aaaa, api error",
            // What the error says, and nothing else of it.
            "save failed: Requested resource not found",
            "Error: Requested resource not found",
            "ResourceNotFoundException (client): Requested resource not found",
            "PHP Fatal error:  Uncaught RuntimeException: Requested resource not found",
            "/gems/raise_response_errors.rb:17:in 'call': Requested resource not found (Aws::DynamoDB::Errors::ResourceNotFoundException)\n\tfrom a.rb:3",
        ] {
            assert!(named(text, &put).is_some(), "{text}");
        }
        for text in [
            "",
            "could not save",
            "TableGone: Requested resource not found",
            "An error occurred (ResourceNotFoundException) when calling the GetItem operation: Requested resource not found",
            "An error occurred (ResourceNotFoundException) when calling the PutItem operation: Another message altogether",
        ] {
            assert!(named(text, &put).is_none(), "{text}");
        }
        let mut head = call("HeadObject", "NotFound", "");
        head.status = 404;
        assert!(
            named(
                "(404) when calling the HeadObject operation: Not Found",
                &head
            )
            .is_some()
        );
    }

    #[test]
    fn tells_an_error_of_the_codes_own_from_one_that_follows_a_calls() {
        const T: &str = "Traceback (most recent call last):\n";
        assert!(own_error(&format!("x\n{T} File\nKeyError: 'id'"), 0));
        assert!(own_error("ok\nTypeError: x is not a function", 0));
        assert!(!own_error("saved 3 orders\ncould not save", 0));
        for own in [
            "a.rb:9:in '<main>': undefined method 'name' for nil (NoMethodError)",
            "Exception in thread \"main\" java.lang.NullPointerException: Cannot invoke",
            "Exception in thread \"main\" java.lang.NullPointerException",
            "Unhandled exception. System.NullReferenceException: Object reference not set",
        ] {
            assert!(own_error(own, 0), "{own}");
        }
        for other in [
            "a.rb:5:in 'rescue in <main>': could not save (RuntimeError)",
            "Exception in thread \"main\" java.lang.RuntimeException: could not save",
            "retrying (KeyError)",
        ] {
            assert!(!own_error(other, 0), "{other}");
        }
        assert!(!own_error(
            &format!("x\n{T}botocore.exceptions.WaiterError: Waiter TableExists failed"),
            0
        ));
        let named = "ClientError: denied\n";
        for (then, own) in [
            (format!("\n{T}KeyError: 'id'"), true),
            (
                format!(
                    "\nThe above exception was the direct cause of the following exception:\n\n{T}SaveFailed: x"
                ),
                false,
            ),
            (
                format!(
                    "\nDuring handling of the above exception, another exception occurred:\n\n{T}SaveFailed: x"
                ),
                false,
            ),
            (
                format!("\nERROR: test_b\n----------\n{T}AssertionError"),
                false,
            ),
        ] {
            assert_eq!(own_error(&format!("{named}{then}"), 5), own, "{then}");
        }
    }
}
