use crate::error::NntpError;
use crate::id::ArticleId;

/// The first line of a response: a three-digit code and optional text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Status {
    pub code: u16,
    pub text: String,
}

impl Status {
    /// `line` is the response line without its line break. A trailing CR is dropped.
    pub(crate) fn parse(line: &[u8]) -> Result<Self, NntpError> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let malformed = || {
            let shown = String::from_utf8_lossy(&line[..line.len().min(40)]).into_owned();
            NntpError::protocol(&format!("not a response line: {shown:?}"))
        };
        let (digits, rest) = line.split_at_checked(3).ok_or_else(malformed)?;
        if !digits.iter().all(u8::is_ascii_digit)
            || !matches!(rest.first(), None | Some(b' ' | b'\t'))
        {
            return Err(malformed());
        }
        let code = digits
            .iter()
            .fold(0u16, |code, digit| code * 10 + u16::from(digit - b'0'));
        if !(100..600).contains(&code) {
            return Err(malformed());
        }
        let text = String::from_utf8_lossy(rest).trim().to_owned();
        Ok(Self { code, text })
    }

    /// Some servers omit the id or the article number. When the reply
    /// names an article, check it before giving any bytes to the sink.
    pub(crate) fn check_article(&self, expected: &ArticleId) -> Result<(), NntpError> {
        let mut fields = self.text.split_ascii_whitespace();
        let id = match fields.next() {
            Some(number) if number.bytes().all(|b| b.is_ascii_digit()) => fields.next(),
            other => other,
        };
        if let Some(id) = id.and_then(|word| word.strip_prefix('<'))
            && id.strip_suffix('>') != Some(expected.as_str())
        {
            return Err(NntpError::protocol(
                "the response names a different article",
            ));
        }
        Ok(())
    }

    pub(crate) fn into_error(self) -> NntpError {
        NntpError::response(self.code, &self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    fn parse(line: &[u8]) -> Option<(u16, String)> {
        Status::parse(line).ok().map(|s| (s.code, s.text))
    }

    #[test]
    fn splits_code_and_text() {
        assert_eq!(
            parse(b"222 0 <a@b> body follows"),
            Some((222, "0 <a@b> body follows".into()))
        );
        assert_eq!(
            parse(b"430 No such article\r"),
            Some((430, "No such article".into()))
        );
        assert_eq!(parse(b"205"), Some((205, String::new())));
        assert_eq!(parse(b"205 "), Some((205, String::new())));
        assert_eq!(parse(b"200\tready"), Some((200, "ready".into())));
    }

    #[test]
    fn non_utf8_text_is_replaced_not_rejected() {
        assert_eq!(parse(b"400 caf\xe9"), Some((400, "caf\u{fffd}".into())));
    }

    #[test]
    fn rejects_lines_that_are_not_responses() {
        for line in [
            &b""[..],
            b"\r",
            b"20",
            b"2x2 hi",
            b"2222 hi",
            b"222-hi",
            b" 222 hi",
            b"+OK ready",
            b"099 low",
            b"600 high",
            b"000",
            b"\xff\xff\xff",
            b"=ybegin part=1",
        ] {
            let error = Status::parse(line).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Fatal, "{line:?}");
            assert_eq!(error.code, None);
        }
    }
}
