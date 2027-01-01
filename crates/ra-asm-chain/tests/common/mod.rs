//! What both consoles' fixture programs work out, worked out here.

/// The table both programs carry in their read-only data.
pub(crate) const TABLE: [u32; 16] = [
    0x0123_4567,
    0x89ab_cdef,
    0xdead_beef,
    0x0bad_f00d,
    0x0000_0001,
    0x8000_0000,
    0x7fff_ffff,
    0xffff_ffff,
    0x1357_9bdf,
    0x0246_8ace,
    0x3141_5926,
    0x2718_2818,
    0x1618_0339,
    0x1414_2135,
    0x1732_0508,
    0x2236_0679,
];

/// The five results a program keeps in memory: the table's sum (each word turns the sum left by
/// five bits and goes into it by exclusive or), a product, a shift with an exclusive or, the
/// table's fourth word read through an address in the data, and a counter that started at zero.
pub(crate) fn results() -> [u32; 5] {
    let sum = TABLE.iter().fold(0u32, |sum, &word| sum.rotate_left(5) ^ word);
    [sum, 1234 * 5678, (0x1234_5678 >> 4) ^ 0xffff, TABLE[3], 7]
}
