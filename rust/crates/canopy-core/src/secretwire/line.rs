//! Incremental framing for the writer socket and its client.
use super::MAX_LINE;
use crate::pathx::js_len;

pub enum Direction {
    Request,
    Reply,
}

pub enum ReadLine {
    More,
    Complete(String),
    TooLong,
}

#[derive(Default)]
pub struct LineBuffer {
    bytes: Vec<u8>,
    counted: usize,
    units: usize,
}

impl LineBuffer {
    pub fn push(&mut self, chunk: &[u8], direction: Direction) -> ReadLine {
        let end = chunk.iter().position(|&byte| byte == b'\n');
        let start = self.bytes.len();
        // The writer checks only the request through the first newline. The
        // client checks the size of the whole received chunk before parsing.
        let (bytes, limit) = match direction {
            Direction::Request => (&chunk[..end.unwrap_or(chunk.len())], MAX_LINE),
            Direction::Reply => (chunk, MAX_LINE * 2),
        };
        self.bytes.extend_from_slice(bytes);
        for part in self.bytes[self.counted..].utf8_chunks() {
            self.units += js_len(part.valid());
            self.counted += part.valid().len();
            let invalid = part.invalid();
            if !invalid.is_empty() {
                if (end.is_none() || matches!(direction, Direction::Reply))
                    && self.counted + invalid.len() == self.bytes.len()
                    && std::str::from_utf8(invalid)
                        .unwrap_err()
                        .error_len()
                        .is_none()
                {
                    break;
                }
                self.units += 1;
                self.counted += invalid.len();
            }
        }
        if self.units > limit {
            return ReadLine::TooLong;
        }
        match end {
            Some(i) => {
                ReadLine::Complete(String::from_utf8_lossy(&self.bytes[..start + i]).into_owned())
            }
            None => ReadLine::More,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reply_limit_counts_the_chunk_and_waits_for_a_complete_character() {
        let mut data = vec![b'x'; MAX_LINE * 2 - 1];
        data.extend_from_slice(&[b'\n', 0xf0]);
        assert!(matches!(
            LineBuffer::default().push(&data, Direction::Reply),
            ReadLine::Complete(_)
        ));
        data.push(0x80);
        data.push(b'y');
        assert!(matches!(
            LineBuffer::default().push(&data, Direction::Reply),
            ReadLine::TooLong
        ));
    }

    #[test]
    fn request_limit_stops_at_newline_and_utf8_sequences_span_reads() {
        let mut buf = LineBuffer::default();
        assert!(matches!(
            buf.push(&[0xf0, 0x9f], Direction::Request),
            ReadLine::More
        ));
        let mut end = vec![0x8e, 0x84, b'\n'];
        end.resize(MAX_LINE + 10, b'a');
        let ReadLine::Complete(line) = buf.push(&end, Direction::Request) else {
            panic!("expected one line")
        };
        assert_eq!(line, "🎄");
    }
}
