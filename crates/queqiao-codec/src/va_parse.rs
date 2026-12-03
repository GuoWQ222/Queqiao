//! Reading H.264 and H.265 headers for the VA-API decoder (va_h264.rs, va_hevc.rs): a NAL unit's payload with the
//! emulation prevention bytes taken out, read bit by bit as the standards' syntax does.

pub(crate) type Result<T> = std::result::Result<T, String>;

/// A NAL unit's payload (after its header), the emulation prevention bytes (the 03 of 00 00 03) taken out.
pub(crate) struct Rbsp {
    data: Vec<u8>,
    /// Bits read so far.
    position: usize,
    /// Where each emulation prevention byte was taken out: the count of payload bytes before it.
    escapes: Vec<usize>,
}

impl Rbsp {
    /// The payload of `bytes` (the NAL unit after its header), at most its first `limit` bytes (a slice's header is
    /// near its start; the rest is the picture's data).
    pub(crate) fn new(bytes: &[u8], limit: usize) -> Rbsp {
        let bytes = &bytes[..bytes.len().min(limit)];
        let mut data = Vec::with_capacity(bytes.len());
        let mut escapes = Vec::new();
        let mut zeros = 0;
        for &byte in bytes {
            if zeros >= 2 && byte == 3 {
                escapes.push(data.len());
                zeros = 0;
                continue;
            }
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            data.push(byte);
        }
        Rbsp {
            data,
            position: 0,
            escapes,
        }
    }

    /// The emulation prevention bytes taken out before the payload's byte `byte`.
    pub(crate) fn escapes_before(&self, byte: usize) -> usize {
        self.escapes.iter().filter(|&&at| at <= byte).count()
    }

    pub(crate) fn flag(&mut self) -> Result<bool> {
        let byte = *self
            .data
            .get(self.position / 8)
            .ok_or("a header ends early")?;
        let bit = byte >> (7 - self.position % 8) & 1;
        self.position += 1;
        Ok(bit != 0)
    }

    /// u(n): `count` bits (at most 32), most significant first.
    pub(crate) fn u(&mut self, count: u32) -> Result<u32> {
        let mut value = 0u64;
        for _ in 0..count {
            value = value << 1 | u64::from(self.flag()?);
        }
        Ok(value as u32)
    }

    /// ue(v), at most 2^32 - 2.
    pub(crate) fn ue(&mut self) -> Result<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return Err("an Exp-Golomb value too long".into());
            }
        }
        let rest = u64::from(self.u(zeros)?);
        Ok(((1u64 << zeros) - 1 + rest) as u32)
    }

    /// ue(v) no larger than `most`.
    pub(crate) fn ue_max(&mut self, most: u32, what: &str) -> Result<u32> {
        let value = self.ue()?;
        if value > most {
            return Err(format!("{what} {value} (at most {most})"));
        }
        Ok(value)
    }

    /// se(v).
    pub(crate) fn se(&mut self) -> Result<i32> {
        let value = i64::from(self.ue()?);
        Ok(if value % 2 == 1 {
            ((value + 1) / 2) as i32
        } else {
            (-(value / 2)) as i32
        })
    }

    pub(crate) fn skip(&mut self, count: usize) -> Result<()> {
        if self.position + count > self.data.len() * 8 {
            return Err("a header ends early".into());
        }
        self.position += count;
        Ok(())
    }

    /// byte_alignment(): a 1, then 0s up to the next whole byte.
    pub(crate) fn byte_alignment(&mut self) -> Result<()> {
        if !self.flag()? {
            return Err("a header's alignment bit is 0".into());
        }
        while !self.position.is_multiple_of(8) {
            if self.flag()? {
                return Err("a header's alignment bits are not 0".into());
            }
        }
        Ok(())
    }

    /// Bits read so far.
    pub(crate) fn position(&self) -> usize {
        self.position
    }

    /// more_rbsp_data(): whether anything is left before the stop bit (the last 1 of the payload).
    pub(crate) fn more_data(&self) -> bool {
        let Some(last) = self.data.iter().rposition(|&byte| byte != 0) else {
            return false;
        };
        let stop = last * 8 + 7 - self.data[last].trailing_zeros() as usize;
        self.position < stop
    }
}

/// Ceil(Log2(n)): the bits of an index below `n`.
pub(crate) fn bits_for(n: u32) -> u32 {
    if n <= 1 {
        0
    } else {
        32 - (n - 1).leading_zeros()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bits_golomb_and_the_stop_bit() {
        // 1 | 010 (ue 1) | 011 (se -1) | 00100 (ue 3) | 1 0000 (stop bit and alignment) after 00 00 03 01.
        let mut r = Rbsp::new(&[0, 0, 3, 1, 0b1010_0110, 0b0100_1000], 64);
        assert_eq!(r.u(24).unwrap(), 1);
        assert!(r.flag().unwrap());
        assert_eq!(r.ue().unwrap(), 1);
        assert!(r.more_data());
        assert_eq!(r.se().unwrap(), -1);
        assert_eq!(r.ue().unwrap(), 3);
        assert!(!r.more_data());
        assert_eq!(r.position(), 24 + 12);
        assert!(r.u(16).is_err());
        assert_eq!(Rbsp::new(&[0xFF; 8], 2).u(17).ok(), None);
        assert_eq!(
            (
                bits_for(1),
                bits_for(2),
                bits_for(3),
                bits_for(64),
                bits_for(65)
            ),
            (0, 1, 2, 6, 7)
        );
    }
}
