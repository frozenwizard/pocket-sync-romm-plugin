//! What the plugin uses of Pocket Sync, behind a trait so tests can stand in for it.

#[cfg(test)]
use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use extism_pdk::json;
use serde::Serialize;

/// What separates a multipart form's parts, unless a part holds it, as a file sent may: then
/// `boundary` adds to it until none does.
const FORM_BOUNDARY: &str = "romm-sync-form-7d1f3c9a";

/// One part of a multipart form: a field the plugin writes, or a file.
pub struct FormPart<'a> {
    pub name: &'a str,
    /// The file's name, for a file. RomM takes a name with any characters but `"` and line breaks,
    /// which a card's file names can't hold anyway.
    pub file_name: Option<&'a str>,
    /// Its type, such as `application/json`, or `None` for plain text.
    pub content_type: Option<&'a str>,
    pub contents: &'a [u8],
}

/// An HTTP request.
#[derive(Clone)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<Vec<u8>>,
}

impl Request {
    /// A GET request for `url`.
    pub fn get(url: String) -> Self {
        Request {
            method: "GET",
            url,
            headers: Vec::new(),
            body: None,
        }
    }

    /// A DELETE request for `url`.
    pub fn delete(url: String) -> Self {
        Request {
            method: "DELETE",
            url,
            headers: Vec::new(),
            body: None,
        }
    }

    /// A POST request sending `fields`, each a name and its value, to `url` as a multipart form.
    pub fn post_form(url: String, fields: &[(&str, &str)]) -> Self {
        let parts: Vec<FormPart> = fields
            .iter()
            .map(|(name, value)| FormPart {
                name,
                file_name: None,
                content_type: None,
                contents: value.as_bytes(),
            })
            .collect();
        Self::post_multipart(url, &parts)
    }

    /// A POST request sending `parts` to `url` as a multipart form.
    pub fn post_multipart(url: String, parts: &[FormPart]) -> Self {
        let boundary = boundary(parts);
        let mut body = Vec::new();
        for part in parts {
            let mut head = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"",
                part.name
            );
            if let Some(file_name) = part.file_name {
                let file_name = file_name.replace(['"', '\r', '\n'], "_");
                head.push_str(&format!("; filename=\"{file_name}\""));
            }
            if let Some(content_type) = part.content_type {
                head.push_str(&format!("\r\nContent-Type: {content_type}"));
            }
            head.push_str("\r\n\r\n");
            body.extend_from_slice(head.as_bytes());
            body.extend_from_slice(part.contents);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let content_type = format!("multipart/form-data; boundary={boundary}");
        Request {
            method: "POST",
            url,
            headers: vec![("Content-Type", content_type)],
            body: Some(body),
        }
    }

    /// A PATCH request sending `body` to `url` as JSON.
    pub fn patch_json(url: String, body: &impl Serialize) -> Self {
        Request {
            method: "PATCH",
            ..Self::post_json(url, body)
        }
    }

    /// A PUT request sending `body` to `url` as JSON.
    pub fn put_json(url: String, body: &impl Serialize) -> Self {
        Request {
            method: "PUT",
            ..Self::post_json(url, body)
        }
    }

    /// A POST request sending `body` to `url` as JSON.
    pub fn post_json(url: String, body: &impl Serialize) -> Self {
        Request {
            method: "POST",
            url,
            headers: vec![("Content-Type", "application/json".into())],
            body: Some(json::to_vec(body).expect("request bodies serialize")),
        }
    }

    /// This request, sending `token` as `Authorization: Bearer …`.
    pub fn with_bearer(mut self, token: &str) -> Self {
        self.headers
            .push(("Authorization", format!("Bearer {token}")));
        self
    }
}

/// A boundary for a multipart form that none of `parts` holds, so none ends early: `FORM_BOUNDARY`,
/// with a number added when a part holds it.
fn boundary(parts: &[FormPart]) -> String {
    let in_a_part = |boundary: &str| {
        parts.iter().any(|part| {
            let fields = [
                part.name,
                part.file_name.unwrap_or(""),
                part.content_type.unwrap_or(""),
            ];
            fields.iter().any(|field| field.contains(boundary))
                || part
                    .contents
                    .windows(boundary.len())
                    .any(|window| window == boundary.as_bytes())
        })
    };
    let mut boundary = FORM_BOUNDARY.to_string();
    let mut number = 0;
    while in_a_part(&boundary) {
        number += 1;
        boundary = format!("{FORM_BOUNDARY}-{number}");
    }
    boundary
}

#[cfg(test)]
impl Request {
    /// The JSON body sent.
    pub fn json(&self) -> json::Value {
        json::from_slice(self.body.as_ref().expect("a body was sent")).unwrap()
    }

    /// The contents of the multipart form part named `name`, as sent.
    pub fn form_part(&self, name: &str) -> Vec<u8> {
        let boundary = self
            .headers
            .iter()
            .find_map(|(header, value)| {
                let value = value.strip_prefix("multipart/form-data; boundary=")?;
                (*header == "Content-Type").then_some(value)
            })
            .expect("a multipart form was sent");
        let body = self.body.as_ref().expect("a body was sent");
        let (_, head_end) = self.form_part_at(name);
        let start = head_end + 4;
        let end = format!("\r\n--{boundary}");
        let end = start + find(&body[start..], end.as_bytes()).unwrap();
        body[start..end].to_vec()
    }

    /// The headers of the multipart form part named `name`, as sent, from its name on.
    pub fn form_part_head(&self, name: &str) -> String {
        let body = self.body.as_ref().expect("a body was sent");
        let (start, end) = self.form_part_at(name);
        String::from_utf8_lossy(&body[start..end]).into_owned()
    }

    /// Where the headers of the multipart form part named `name` start and end in the body sent,
    /// from its name on.
    fn form_part_at(&self, name: &str) -> (usize, usize) {
        let body = self.body.as_ref().expect("a body was sent");
        let head = format!("form-data; name=\"{name}\"");
        let start = find(body, head.as_bytes()).unwrap_or_else(|| panic!("no form part {name}"));
        (start, start + find(&body[start..], b"\r\n\r\n").unwrap())
    }
}

/// Where `needle` first is in `haystack`.
#[cfg(test)]
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// An HTTP response.
#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Pocket Sync, the plugin's host: its log, the network and the browser.
pub trait PocketSync {
    /// Writes `text` to the log Pocket Sync shows. Pocket Sync adds it to the log's last line until
    /// a line break, so a line can be left open and finished later (Architecture §12).
    fn write(&mut self, text: &str);

    /// Writes a whole line to the log.
    fn log(&mut self, line: &str) {
        self.write(&format!("{line}\n"));
    }

    /// Sends `request`, returning its response, or `None` when it fails without one. Most such
    /// failures (a refused connection, an unknown server, a bad certificate) end the plugin's call
    /// instead. Extism's reason isn't passed on: it can't be translated.
    fn send(&mut self, request: &Request) -> Option<Response>;

    /// Opens `url` in the user's browser. When the browser can't be opened, Pocket Sync ends the
    /// plugin's call.
    fn open_url(&mut self, url: &str);

    /// Waits for `duration`.
    fn wait(&mut self, duration: Duration);
}

/// A stand-in for Pocket Sync that keeps the log, answers requests from a list, and doesn't wait.
#[cfg(test)]
#[derive(Default)]
pub struct FakePocketSync {
    /// The log's lines, the last one perhaps still open.
    pub lines: Vec<String>,
    /// Whether the last of `lines` is still open: written to without a line break after it.
    open: bool,
    /// Every request sent, in order.
    pub sent: Vec<Request>,
    /// Every URL opened in the browser, in order.
    pub opened: Vec<String>,
    /// How long the plugin has waited, in all.
    pub waited: Duration,
    /// The answers still to give, by method and URL.
    responses: HashMap<(&'static str, String), VecDeque<Option<Response>>>,
}

#[cfg(test)]
impl FakePocketSync {
    /// Answers `method` requests to `url` with `status` and `body`. Called again for the same
    /// request, it queues an answer for the next one; the last answer queued is given from then on.
    pub fn respond(
        &mut self,
        method: &'static str,
        url: &str,
        status: u16,
        body: impl AsRef<[u8]>,
    ) {
        let response = Response {
            status,
            body: body.as_ref().to_vec(),
        };
        self.queue(method, url, Some(response));
    }

    /// Answers `method` requests to `url` with `status` and `body`, in place of the answers queued.
    pub fn respond_instead(
        &mut self,
        method: &'static str,
        url: &str,
        status: u16,
        body: impl AsRef<[u8]>,
    ) {
        self.responses.remove(&(method, url.into()));
        self.respond(method, url, status, body);
    }

    /// Fails `method` requests to `url` without a response.
    pub fn fail(&mut self, method: &'static str, url: &str) {
        self.queue(method, url, None);
    }

    fn queue(&mut self, method: &'static str, url: &str, answer: Option<Response>) {
        self.responses
            .entry((method, url.into()))
            .or_default()
            .push_back(answer);
    }
}

#[cfg(test)]
impl PocketSync for FakePocketSync {
    // As Pocket Sync does: text joins the last line until a line break, and a line break with no
    // text before it leaves a blank line.
    fn write(&mut self, text: &str) {
        let pieces: Vec<&str> = text.split('\n').collect();
        let last = pieces.len() - 1;
        for (index, piece) in pieces.into_iter().enumerate() {
            if index > 0 {
                self.open = false;
            }
            // Nothing after the last line break: no line has started.
            if index == last && piece.is_empty() {
                break;
            }
            match self.open {
                true => self.lines.last_mut().expect("an open line").push_str(piece),
                false => self.lines.push(piece.into()),
            }
            self.open = true;
        }
    }

    fn send(&mut self, request: &Request) -> Option<Response> {
        self.sent.push(request.clone());
        let answers = self
            .responses
            .get_mut(&(request.method, request.url.clone()))
            .unwrap_or_else(|| panic!("unexpected request: {} {}", request.method, request.url));
        if answers.len() > 1 {
            answers.pop_front().unwrap()
        } else {
            answers[0].clone()
        }
    }

    fn open_url(&mut self, url: &str) {
        self.opened.push(url.into());
    }

    fn wait(&mut self, duration: Duration) {
        self.waited += duration;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A line left open takes the progress lines under it, and its mark ends the last of them.
    #[test]
    fn the_log_adds_text_to_its_last_line_until_a_line_break_as_pocket_sync_does() {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.log("Games to copy: 1 (70 MB)");
        pocket_sync.write("Copying Tetris…");
        pocket_sync.write("\n34 MB of 70 MB downloaded");
        pocket_sync.write("\n70 MB of 70 MB downloaded");
        pocket_sync.write(" ✅\n");
        pocket_sync.write("Copying Pong…");
        pocket_sync.write(" ❌\n");
        pocket_sync.log("Games copied: 1 of 2");
        // Progress with no line open would leave a blank line.
        pocket_sync.write("\n34 MB of 70 MB downloaded\n");
        assert_eq!(
            pocket_sync.lines,
            [
                "Games to copy: 1 (70 MB)",
                "Copying Tetris…",
                "34 MB of 70 MB downloaded",
                "70 MB of 70 MB downloaded ✅",
                "Copying Pong… ❌",
                "Games copied: 1 of 2",
                "",
                "34 MB of 70 MB downloaded",
            ]
        );
    }

    fn file_part(contents: &[u8]) -> FormPart<'_> {
        FormPart {
            name: "save",
            file_name: Some("Tetris.sav"),
            content_type: Some("application/octet-stream"),
            contents,
        }
    }

    #[test]
    fn a_form_sends_each_field_and_file_between_boundaries() {
        let manifest = FormPart {
            name: "manifest",
            file_name: None,
            content_type: Some("application/json"),
            contents: b"{}",
        };
        let request = Request::post_multipart("u".into(), &[manifest, file_part(b"\0\xffsave")]);
        let body = request.body.clone().unwrap();
        let expected = [
            "--romm-sync-form-7d1f3c9a\r\n",
            "Content-Disposition: form-data; name=\"manifest\"\r\n",
            "Content-Type: application/json\r\n\r\n{}\r\n",
            "--romm-sync-form-7d1f3c9a\r\n",
            "Content-Disposition: form-data; name=\"save\"; filename=\"Tetris.sav\"\r\n",
            "Content-Type: application/octet-stream\r\n\r\n",
        ]
        .concat();
        assert!(body.starts_with(expected.as_bytes()));
        assert!(body.ends_with(b"\0\xffsave\r\n--romm-sync-form-7d1f3c9a--\r\n"));
        assert_eq!(request.form_part("save"), b"\0\xffsave");
    }

    #[test]
    fn a_file_holding_the_boundary_gets_another() {
        let contents = b"xx--romm-sync-form-7d1f3c9a and romm-sync-form-7d1f3c9a-1";
        let request = Request::post_multipart("u".into(), &[file_part(contents)]);
        let content_type = &request.headers[0].1;
        assert_eq!(
            content_type,
            "multipart/form-data; boundary=romm-sync-form-7d1f3c9a-2"
        );
        assert_eq!(request.form_part("save"), contents);
    }

    #[test]
    fn a_file_name_cant_end_its_header() {
        let part = FormPart {
            file_name: Some("a\"b\r\nc.sav"),
            ..file_part(b"")
        };
        let request = Request::post_multipart("u".into(), &[part]);
        assert!(
            request
                .form_part_head("save")
                .contains("filename=\"a_b__c.sav\"")
        );
    }
}
