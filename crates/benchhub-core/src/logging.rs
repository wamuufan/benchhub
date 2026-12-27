pub use benchhub_types::{clean_terminal_chunk, TerminalRingBuffer};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ring_buffer_basic() {
        let mut buf = TerminalRingBuffer::new(3);
        buf.push_str("line 1\n");
        buf.push_str("line 2\n");
        buf.push_str("line 3\n");
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.to_string(), "line 1\nline 2\nline 3\n");

        buf.push_str("line 4\n");
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.to_string(), "line 2\nline 3\nline 4\n");
    }

    #[test]
    fn test_ring_buffer_partial_lines() {
        let mut buf = TerminalRingBuffer::new(3);
        buf.push_str("part1 ");
        buf.push_str("part2\n");
        assert_eq!(buf.to_string(), "part1 part2\n");

        buf.push_str("another partial");
        assert_eq!(buf.to_string(), "part1 part2\nanother partial");

        buf.push_str(" completed\n");
        assert_eq!(buf.to_string(), "part1 part2\nanother partial completed\n");
    }

    #[test]
    fn test_ring_buffer_resize() {
        let mut buf = TerminalRingBuffer::new(5);
        for i in 1..=5 {
            buf.push_str(&format!("line {}\n", i));
        }
        assert_eq!(buf.len(), 5);

        buf.set_max_lines(2);
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.to_string(), "line 4\nline 5\n");
    }

    #[test]
    fn test_ring_buffer_clear() {
        let mut buf = TerminalRingBuffer::new(5);
        buf.push_str("some lines\nhere\n");
        assert!(!buf.is_empty());
        buf.clear();
        assert!(buf.is_empty());
        assert_eq!(buf.to_string(), "");
    }
}
