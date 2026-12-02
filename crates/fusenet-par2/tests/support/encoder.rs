//! A PAR2 encoder for tests, written from the spec and sharing nothing with the crate's `gf`
//! module: products are carry-less shift-and-reduce, and the per-coefficient lookup tables are
//! built from them. A bug in the crate's tables cannot cancel out against the same bug here, and
//! the fixtures check this encoder byte for byte against `par2`'s recovery data.

/// The field polynomial: x^16 + x^12 + x^3 + x + 1.
const POLY: u32 = 0x1_100B;

pub fn mul(a: u16, b: u16) -> u16 {
    let (mut a, mut b, mut product) = (u32::from(a), u32::from(b), 0u32);
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a <<= 1;
        if a & 0x1_0000 != 0 {
            a ^= POLY;
        }
        b >>= 1;
    }
    product as u16
}

pub fn pow(base: u16, exponent: u32) -> u16 {
    let (mut result, mut square, mut e) = (1u16, base, exponent);
    while e != 0 {
        if e & 1 != 0 {
            result = mul(result, square);
        }
        square = mul(square, square);
        e >>= 1;
    }
    result
}

/// The spec's constants for the first `count` input slices: successive powers of two whose
/// exponent is not divisible by 3, 5, 17 or 257.
pub fn constants(count: usize) -> Vec<u16> {
    (1u32..65535)
        .filter(|n| [3, 5, 17, 257].iter().all(|p| !n.is_multiple_of(*p)))
        .take(count)
        .map(|n| pow(2, n))
        .collect()
}

/// The data of the recovery slice with `exponent`: for each 16-bit word position, the sum over
/// all input slices of the slice's word times its constant to the `exponent`. `files` are the
/// file contents in Main packet order; a short last slice counts as zero padded.
pub fn recovery_data(slice_size: usize, files: &[&[u8]], exponent: u32) -> Vec<u8> {
    let total: usize = files.iter().map(|f| f.len().div_ceil(slice_size)).sum();
    let constants = constants(total);
    let mut out = vec![0u8; slice_size];
    let mut padded = vec![0u8; slice_size];
    let mut index = 0;
    for file in files {
        for chunk in file.chunks(slice_size) {
            padded[..chunk.len()].copy_from_slice(chunk);
            padded[chunk.len()..].fill(0);
            accumulate(&mut out, &padded, pow(constants[index], exponent));
            index += 1;
        }
    }
    out
}

/// The products of `c` with every low byte and every high byte of a word. Multiplication by `c`
/// is linear over XOR, so each table is built from the 16 products with single bits.
fn tables(c: u16) -> ([u16; 256], [u16; 256]) {
    let bit_products: Vec<u16> = (0..16).map(|k| mul(c, 1 << k)).collect();
    let (mut low, mut high) = ([0u16; 256], [0u16; 256]);
    for x in 1..256usize {
        let k = x.trailing_zeros() as usize;
        low[x] = low[x & (x - 1)] ^ bit_products[k];
        high[x] = high[x & (x - 1)] ^ bit_products[8 + k];
    }
    (low, high)
}

/// `out ^= c * input` word by word.
fn accumulate(out: &mut [u8], input: &[u8], c: u16) {
    let (low, high) = tables(c);
    let (out_words, _) = out.as_chunks_mut::<2>();
    let (input_words, _) = input.as_chunks::<2>();
    for (o, w) in out_words.iter_mut().zip(input_words) {
        let product = low[usize::from(w[0])] ^ high[usize::from(w[1])];
        o[0] ^= product as u8;
        o[1] ^= (product >> 8) as u8;
    }
}
