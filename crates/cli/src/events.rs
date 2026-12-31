//! Reads server-sent events out of pieces that can end anywhere.

#[derive(Default)]
pub struct Events {
    bytes: Vec<u8>,
    data: Option<String>,
}

impl Events {
    pub fn add(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// The data of the next complete event.
    pub fn next(&mut self) -> Option<String> {
        while let Some(end) = self.bytes.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.bytes.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if let Some(data) = self.data.take() {
                    return Some(data);
                }
            } else if let Some(more) = line.strip_prefix("data:") {
                let more = more.strip_prefix(' ').unwrap_or(more);
                match &mut self.data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(more);
                    }
                    None => self.data = Some(more.to_owned()),
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_put_together_from_any_pieces() {
        let text =
            ": hello\n\nid: 1\ndata: {\"a\":\"🙂\"}\n\ndata:one\r\ndata: two\r\n\r\ndata: half";
        for size in 1..text.len() {
            let mut events = Events::default();
            let mut all = Vec::new();
            for piece in text.as_bytes().chunks(size) {
                events.add(piece);
                while let Some(event) = events.next() {
                    all.push(event);
                }
            }
            assert_eq!(all, ["{\"a\":\"🙂\"}", "one\ntwo"], "pieces of {size}");
        }
    }
}
