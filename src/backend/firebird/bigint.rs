//! Big unsigned integers, just enough for Firebird's SRP login: compare,
//! add, subtract, multiply, divide with remainder and power modulo a
//! 1024-bit prime. (DB-054, D-042)
//!
//! A number is a vector of 32-bit limbs, least significant first, with no
//! zero limb at the top, so zero is the empty vector and every number has
//! exactly one spelling. Products of two limbs fit in a `u64`, which keeps
//! the carries simple to follow.
//!
//! Division is Knuth's algorithm D (The Art of Computer Programming,
//! volume 2, section 4.3.1): estimate each quotient limb from the top two
//! limbs, correct the estimate, subtract, and add back in the rare case it
//! was still one too large.
//!
//! Nothing here is constant-time. The numbers are a login's ephemeral keys
//! and the password's hash, worked on once per connection on the user's own
//! machine; Firebird's own client makes the same trade.

use std::cmp::Ordering;

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct BigUint {
    limbs: Vec<u32>,
}

impl BigUint {
    pub fn zero() -> Self {
        BigUint::default()
    }

    pub fn from_u64(value: u64) -> Self {
        let mut n = BigUint {
            limbs: vec![value as u32, (value >> 32) as u32],
        };
        n.trim();
        n
    }

    /// Read big-endian bytes; leading zero bytes are allowed.
    pub fn from_bytes_be(bytes: &[u8]) -> Self {
        let mut limbs = Vec::with_capacity(bytes.len() / 4 + 1);
        for chunk in bytes.rchunks(4) {
            let mut limb = 0u32;
            for &b in chunk {
                limb = (limb << 8) | u32::from(b);
            }
            limbs.push(limb);
        }
        let mut n = BigUint { limbs };
        n.trim();
        n
    }

    /// Big-endian bytes with no leading zero byte (empty for zero), the form
    /// Firebird hashes.
    pub fn to_bytes_be(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.limbs.len() * 4);
        for limb in self.limbs.iter().rev() {
            out.extend_from_slice(&limb.to_be_bytes());
        }
        let first = out.iter().position(|&b| b != 0).unwrap_or(out.len());
        out.split_off(first)
    }

    /// Read hexadecimal digits in either case. `None` for anything else.
    pub fn from_hex(text: &str) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        let mut bytes = Vec::with_capacity(text.len() / 2 + 1);
        let digits: Vec<u8> = text
            .bytes()
            .map(|c| (c as char).to_digit(16).map(|d| d as u8))
            .collect::<Option<_>>()?;
        // An odd count gets an implied leading zero.
        let mut rest = digits.as_slice();
        if rest.len() % 2 == 1 {
            bytes.push(rest[0]);
            rest = &rest[1..];
        }
        for pair in rest.chunks(2) {
            bytes.push((pair[0] << 4) | pair[1]);
        }
        Some(BigUint::from_bytes_be(&bytes))
    }

    /// Upper-case hexadecimal with no leading zero, as Firebird writes it;
    /// zero is `0`.
    pub fn to_hex(&self) -> String {
        let bytes = self.to_bytes_be();
        let mut text: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
        if text.starts_with('0') {
            text.remove(0);
        }
        if text.is_empty() { "0".into() } else { text }
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// Number of significant bits.
    pub fn bits(&self) -> usize {
        match self.limbs.last() {
            Some(top) => self.limbs.len() * 32 - top.leading_zeros() as usize,
            None => 0,
        }
    }

    fn bit(&self, index: usize) -> bool {
        self.limbs
            .get(index / 32)
            .is_some_and(|limb| limb >> (index % 32) & 1 == 1)
    }

    /// Drop zero limbs from the top.
    fn trim(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    pub fn add(&self, other: &BigUint) -> BigUint {
        let (long, short) = if self.limbs.len() >= other.limbs.len() {
            (&self.limbs, &other.limbs)
        } else {
            (&other.limbs, &self.limbs)
        };
        let mut limbs = Vec::with_capacity(long.len() + 1);
        let mut carry = 0u64;
        for (i, &a) in long.iter().enumerate() {
            let sum = u64::from(a) + u64::from(short.get(i).copied().unwrap_or(0)) + carry;
            limbs.push(sum as u32);
            carry = sum >> 32;
        }
        if carry > 0 {
            limbs.push(carry as u32);
        }
        BigUint { limbs }
    }

    /// `self - other`, or `None` when `other` is larger.
    pub fn checked_sub(&self, other: &BigUint) -> Option<BigUint> {
        if *self < *other {
            return None;
        }
        let mut limbs = Vec::with_capacity(self.limbs.len());
        let mut borrow = 0i64;
        for (i, &a) in self.limbs.iter().enumerate() {
            let mut diff = i64::from(a) - i64::from(other.limbs.get(i).copied().unwrap_or(0)) - borrow;
            borrow = 0;
            if diff < 0 {
                diff += 1 << 32;
                borrow = 1;
            }
            limbs.push(diff as u32);
        }
        let mut n = BigUint { limbs };
        n.trim();
        Some(n)
    }

    /// Schoolbook multiplication: every limb of one times every limb of the
    /// other. A limb product plus two carries never exceeds `u64::MAX`.
    pub fn mul(&self, other: &BigUint) -> BigUint {
        if self.is_zero() || other.is_zero() {
            return BigUint::zero();
        }
        let mut limbs = vec![0u32; self.limbs.len() + other.limbs.len()];
        for (i, &a) in self.limbs.iter().enumerate() {
            let mut carry = 0u64;
            for (j, &b) in other.limbs.iter().enumerate() {
                let t = u64::from(a) * u64::from(b) + u64::from(limbs[i + j]) + carry;
                limbs[i + j] = t as u32;
                carry = t >> 32;
            }
            limbs[i + other.limbs.len()] = carry as u32;
        }
        let mut n = BigUint { limbs };
        n.trim();
        n
    }

    /// Quotient and remainder, or `None` when dividing by zero.
    pub fn div_rem(&self, divisor: &BigUint) -> Option<(BigUint, BigUint)> {
        if divisor.is_zero() {
            return None;
        }
        if *self < *divisor {
            return Some((BigUint::zero(), self.clone()));
        }
        if divisor.limbs.len() == 1 {
            let (q, r) = self.div_rem_small(divisor.limbs[0]);
            return Some((q, BigUint::from_u64(u64::from(r))));
        }
        Some(self.div_rem_knuth(divisor))
    }

    /// Division by one limb, top limb first.
    fn div_rem_small(&self, divisor: u32) -> (BigUint, u32) {
        let d = u64::from(divisor);
        let mut quotient = vec![0u32; self.limbs.len()];
        let mut rem = 0u64;
        for i in (0..self.limbs.len()).rev() {
            let cur = (rem << 32) | u64::from(self.limbs[i]);
            quotient[i] = (cur / d) as u32;
            rem = cur % d;
        }
        let mut q = BigUint { limbs: quotient };
        q.trim();
        (q, rem as u32)
    }

    /// Algorithm D for a divisor of two or more limbs, with `self >= divisor`.
    fn div_rem_knuth(&self, divisor: &BigUint) -> (BigUint, BigUint) {
        const BASE: u64 = 1 << 32;
        // Shift both so the divisor's top bit is set; the quotient estimates
        // are then off by at most two.
        let shift = divisor.limbs.last().map_or(0, |top| top.leading_zeros());
        // The divisor keeps its length: its top limb has room for the shift.
        let mut v = shift_left(&divisor.limbs, shift);
        v.truncate(divisor.limbs.len());
        // The dividend gains one limb, for the bits shifted out of its top.
        let mut u = shift_left(&self.limbs, shift);
        u.resize(self.limbs.len() + 1, 0);
        let n = v.len();
        let m = u.len() - n - 1;
        let mut quotient = vec![0u32; m + 1];
        let v_top = u64::from(v[n - 1]);
        let v_next = u64::from(v[n - 2]);

        for j in (0..=m).rev() {
            let num = (u64::from(u[j + n]) << 32) | u64::from(u[j + n - 1]);
            let mut qhat = num / v_top;
            let mut rhat = num % v_top;
            while qhat >= BASE || qhat * v_next > ((rhat << 32) | u64::from(u[j + n - 2])) {
                qhat -= 1;
                rhat += v_top;
                if rhat >= BASE {
                    break;
                }
            }

            // u[j..=j+n] -= qhat * v
            let mut borrow = 0i64;
            let mut carry = 0u64;
            for i in 0..n {
                let product = qhat * u64::from(v[i]) + carry;
                carry = product >> 32;
                let t = i64::from(u[i + j]) - borrow - (product & 0xffff_ffff) as i64;
                u[i + j] = t as u32;
                borrow = i64::from(t < 0);
            }
            let t = i64::from(u[j + n]) - borrow - carry as i64;
            u[j + n] = t as u32;

            if t < 0 {
                // The estimate was one too large: add the divisor back once.
                qhat -= 1;
                let mut c = 0u64;
                for i in 0..n {
                    let sum = u64::from(u[i + j]) + u64::from(v[i]) + c;
                    u[i + j] = sum as u32;
                    c = sum >> 32;
                }
                u[j + n] = u[j + n].wrapping_add(c as u32);
            }
            quotient[j] = qhat as u32;
        }

        let mut q = BigUint { limbs: quotient };
        q.trim();
        let mut r = BigUint {
            limbs: shift_right(&u[..n], shift),
        };
        r.trim();
        (q, r)
    }

    /// `self mod modulus`; zero for a zero modulus.
    pub fn modulo(&self, modulus: &BigUint) -> BigUint {
        self.div_rem(modulus).map(|(_, r)| r).unwrap_or_default()
    }

    /// `self^exponent mod modulus` by square-and-multiply, top bit first.
    /// Zero for a zero modulus.
    pub fn mod_pow(&self, exponent: &BigUint, modulus: &BigUint) -> BigUint {
        if modulus.is_zero() {
            return BigUint::zero();
        }
        let one = BigUint::from_u64(1);
        if *modulus == one {
            return BigUint::zero();
        }
        let base = self.modulo(modulus);
        let mut result = one;
        for i in (0..exponent.bits()).rev() {
            result = result.mul(&result).modulo(modulus);
            if exponent.bit(i) {
                result = result.mul(&base).modulo(modulus);
            }
        }
        result
    }

    /// `(self - other) mod modulus`, never negative.
    pub fn mod_sub(&self, other: &BigUint, modulus: &BigUint) -> BigUint {
        let a = self.modulo(modulus);
        let b = other.modulo(modulus);
        match a.checked_sub(&b) {
            Some(diff) => diff,
            // a < b: wrap around through the modulus.
            None => modulus.checked_sub(&b).map(|m_b| m_b.add(&a)).unwrap_or_default(),
        }
    }
}

impl Ord for BigUint {
    fn cmp(&self, other: &Self) -> Ordering {
        self.limbs
            .len()
            .cmp(&other.limbs.len())
            .then_with(|| self.limbs.iter().rev().cmp(other.limbs.iter().rev()))
    }
}

impl PartialOrd for BigUint {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Limbs shifted left by `shift` bits (0 to 31), keeping the bits that
/// leave the top limb in one more limb (zero when `shift` is 0).
fn shift_left(limbs: &[u32], shift: u32) -> Vec<u32> {
    let mut out = Vec::with_capacity(limbs.len() + 1);
    if shift == 0 {
        out.extend_from_slice(limbs);
        out.push(0);
        return out;
    }
    let mut carry = 0u32;
    for &limb in limbs {
        out.push((limb << shift) | carry);
        carry = limb >> (32 - shift);
    }
    out.push(carry);
    out
}

/// Limbs shifted right by `shift` bits (0 to 31).
fn shift_right(limbs: &[u32], shift: u32) -> Vec<u32> {
    if shift == 0 {
        return limbs.to_vec();
    }
    let mut out = vec![0u32; limbs.len()];
    for i in 0..limbs.len() {
        let high = limbs.get(i + 1).map_or(0, |next| next << (32 - shift));
        out[i] = (limbs[i] >> shift) | high;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> BigUint {
        BigUint::from_hex(text).unwrap()
    }

    /// The 1024-bit prime of Firebird's SRP group.
    const PRIME: &str = "E67D2E994B2F900C3F41F08F5BB2627ED0D49EE1FE767A52EFCD565C\
                         D6E768812C3E1E9CE8F0A8BEA6CB13CD29DDEBF7A96D4A93B55D488D\
                         F099A15C89DCB0640738EB2CBDD9A8F7BAB561AB1B0DC1C6CDABF303\
                         264A08D1BCA932D1F1EE428B619D970F342ABA9A65793B8B2F041AE5\
                         364350C16F735F56ECBCA87BD57B29E7";

    #[test]
    fn bytes_and_hex_round_trip_without_leading_zeros() {
        assert!(BigUint::from_bytes_be(&[0, 0, 0]).is_zero());
        assert_eq!(BigUint::zero().to_bytes_be(), Vec::<u8>::new());
        assert_eq!(BigUint::zero().to_hex(), "0");
        let n = BigUint::from_bytes_be(&[0, 0x01, 0x02, 0x03, 0x04, 0x05]);
        assert_eq!(n.to_bytes_be(), [1, 2, 3, 4, 5]);
        assert_eq!(n.to_hex(), "102030405");
        assert_eq!(hex("0102030405"), n);
        assert_eq!(hex("abcDEF"), hex("ABCDEF"));
        assert_eq!(BigUint::from_hex(""), None);
        assert_eq!(BigUint::from_hex("12G4"), None);
        assert_eq!(hex(PRIME).bits(), 1024);
        assert_eq!(hex(PRIME).to_hex(), PRIME);
    }

    #[test]
    fn products_and_quotients_match_python() {
        // Values computed with Python's integers: a * c, a // c, a % c.
        let a = hex(&format!("{}{}", "F".repeat(64), "0123456789ABCDEF".repeat(4)));
        let c = hex(&format!("8000000000000001{}1", "0".repeat(15)));
        assert_eq!(
            a.mul(&c).to_hex(),
            "80000000000000010000000000000000FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF8091A2B3C4D5E6F681B4E81B4E81B4E582D82D82D82D82D582D82D82D82D82D582468ACF13579BDE0123456789ABCDEF"
        );
        let (q, r) = a.div_rem(&c).unwrap();
        assert_eq!(
            q.to_hex(),
            "1FFFFFFFFFFFFFFFC0000000000000003FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF602468ACF13579BF1FDB97530ECA8640E"
        );
        assert_eq!(r.to_hex(), "123456789ABCDEF0369D0369D0369E1");
        assert!(a.div_rem(&BigUint::zero()).is_none());
        assert_eq!(a.modulo(&BigUint::zero()), BigUint::zero());
    }

    #[test]
    fn powers_modulo_the_srp_prime_match_python() {
        let n = hex(PRIME);
        let x = hex(&"1234567890ABCDEF".repeat(16)).modulo(&n);
        let e = hex(&"FEDCBA0987654321".repeat(16));
        assert_eq!(
            x.mod_pow(&e, &n).to_hex(),
            "AC2B66ECED2ED6756AB5EA42DB00C97D5A995AAC11CB5C7F0843E3355C57BFF88ACAA682EB16971D62AA608EE037D4495B06D910949F21C6653126C63E8BFEF44D42C31C32CD247C1EF47BAD10DD2D3A7EF9DF9EFA67A999FB35780B1476D1C28FBB9BF727141A0E9C9FE280DAFD42E4B84D304F648F57B478502E4568B1C35E"
        );
        assert_eq!(
            BigUint::from_u64(3).mod_pow(&BigUint::from_u64(65_537), &n).to_hex(),
            "8C84E3FE7F55F6F3EC6BDA9939D3FAF3CA9541E503DEF53C04C1B1C35A124A5AD2A64BC6C6CED5E95AD5A3AC7FA668C2EFBEB8AC93B1A9DC0BD4F109AB61CE8AF54F7054F608521B5FF0F2822D3C8E4DED2E0FA245C6F7B23D7538C9E971D922E7B180A1D367B881E700837AE89F8657CD5E0D70E31ED7171342275920E79423"
        );
        assert_eq!(x.mod_pow(&BigUint::zero(), &n), BigUint::from_u64(1));
        assert_eq!(x.mod_pow(&e, &BigUint::from_u64(1)), BigUint::zero());
    }

    #[test]
    fn subtraction_modulo_never_goes_negative() {
        let m = BigUint::from_u64(97);
        let small = BigUint::from_u64(5);
        let large = BigUint::from_u64(90);
        assert_eq!(small.mod_sub(&large, &m), BigUint::from_u64(12));
        assert_eq!(large.mod_sub(&small, &m), BigUint::from_u64(85));
        assert_eq!(small.checked_sub(&large), None);
        assert_eq!(large.checked_sub(&large), Some(BigUint::zero()));
    }

    /// A small deterministic generator, so a failure repeats.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// Limbs biased toward the values that stress Algorithm D's
        /// estimate and add-back steps: all ones, the top bit alone, zero.
        fn number(&mut self, max_limbs: usize) -> BigUint {
            let len = (self.next() as usize % max_limbs) + 1;
            let limbs = (0..len)
                .map(|_| match self.next() % 5 {
                    0 => u32::MAX,
                    1 => 0x8000_0000,
                    2 => 0,
                    3 => 1,
                    _ => self.next() as u32,
                })
                .collect();
            let mut n = BigUint { limbs };
            n.trim();
            n
        }
    }

    #[test]
    fn every_division_puts_the_dividend_back_together() {
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        for _ in 0..20_000 {
            let a = rng.number(12);
            let d = rng.number(6);
            if d.is_zero() {
                continue;
            }
            let (q, r) = a.div_rem(&d).unwrap();
            assert!(r < d, "remainder {r:?} not below divisor {d:?}");
            assert_eq!(q.mul(&d).add(&r), a, "{a:?} / {d:?}");
        }
    }

    #[test]
    fn the_add_back_step_is_taken_and_correct() {
        // A case from the classic test set for Algorithm D, scaled to 32-bit
        // limbs: the first quotient estimate is one too large.
        let a = BigUint {
            limbs: vec![0, 0, 0x8000_0000, 0x7fff_ffff],
        };
        let d = BigUint {
            limbs: vec![1, 0, 0x8000_0000],
        };
        let (q, r) = a.div_rem(&d).unwrap();
        assert_eq!(q.mul(&d).add(&r), a);
        assert!(r < d);
        assert_eq!(q, BigUint::from_u64(0xffff_fffe));
    }
}
