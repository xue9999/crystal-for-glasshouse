use std::io::{self, Write};

use serde_json::Value;

// The separate Wayland file has at most one fixed-size reply per requested frame.
const FRAME_LIMIT: usize = 16_384;
const BYTE_LIMIT: usize = 12 * 1024 * 1024;
const FRAME_STOP: &[u8] = b"{\"event\":\"trace_stopped\",\"reason\":\"frame_limit\"}\n";
const BYTE_STOP: &[u8] = b"{\"event\":\"trace_stopped\",\"reason\":\"byte_limit\"}\n";

pub(super) struct TraceLog<W> {
    output: W,
    line: Vec<u8>,
    bytes_left: usize,
    frames_left: usize,
    pub(super) enabled: bool,
}

impl<W: Write> TraceLog<W> {
    pub(super) fn new(output: W) -> Self {
        Self {
            output,
            line: Vec::new(),
            bytes_left: BYTE_LIMIT - FRAME_STOP.len().max(BYTE_STOP.len()),
            frames_left: FRAME_LIMIT,
            enabled: true,
        }
    }

    pub(super) fn record(&mut self, value: impl FnOnce() -> Value) -> io::Result<()> {
        if self.enabled {
            self.line.clear();
            serde_json::to_writer(&mut self.line, &value())?;
            self.line.push(b'\n');
            if self.line.len() > self.bytes_left {
                self.stop(BYTE_STOP)?;
            } else {
                self.output.write_all(&self.line)?;
                self.bytes_left -= self.line.len();
            }
        }
        Ok(())
    }

    pub(super) fn frame_complete(&mut self) -> io::Result<()> {
        if self.enabled {
            self.frames_left -= 1;
            if self.frames_left == 0 {
                self.stop(FRAME_STOP)?;
            }
        }
        Ok(())
    }

    fn stop(&mut self, marker: &[u8]) -> io::Result<()> {
        self.enabled = false;
        self.output.write_all(marker)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn caps_frames_and_keeps_complete_json_lines() {
        let mut trace = TraceLog::new(Vec::new());
        trace.frames_left = 2;
        for i in 0..10 {
            trace
                .record(|| {
                    assert!(i < 2);
                    json!({"frame":i})
                })
                .unwrap();
            trace.frame_complete().unwrap();
        }
        let lines: Vec<Value> = String::from_utf8(trace.output)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(
            lines,
            vec![
                json!({"frame":0}),
                json!({"frame":1}),
                json!({"event":"trace_stopped","reason":"frame_limit"})
            ]
        );
    }

    #[test]
    fn caps_input_even_when_no_frame_is_submitted() {
        let mut trace = TraceLog::new(Vec::new());
        trace.bytes_left = 5;
        trace.record(|| json!(true)).unwrap();
        trace.record(|| json!(123)).unwrap();
        trace.record(|| unreachable!()).unwrap();
        assert_eq!(
            trace.output.as_slice(),
            [b"true\n".as_slice(), BYTE_STOP].concat()
        );
    }
}
