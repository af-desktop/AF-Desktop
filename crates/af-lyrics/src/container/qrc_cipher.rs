//! QRC 的 DES 变体，仅用于兼容歌词容器。置换使用 DES 位编号，字节序和 S 盒使用 QRC 约定。

const KEY: &[u8; 24] = b"!@#)(*$%123ZXC!@!@#)(NHL";
const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];
const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30,
    37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];
const PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60,
    52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29,
    21, 13, 5, 28, 20, 12, 4,
];
const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 42, 53,
    32, 38, 48, 56, 31, 41, 52, 46, 34, 49, 45, 50, 40, 57, 35, 54, 47, 43, 51, 37, 30, 33,
];
const E: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18,
    19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];
const P: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];
const ROTATIONS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

// 每个十六进制数是一个 S 盒行，从高位起每四位代表一列。保留 QRC 与标准 DES 不同的表项。
const SBOX: [[u64; 4]; 8] = [
    [
        0xe4d12fb83a6c5907,
        0x0f74e2d1a6cb9538,
        0x41e8d62bfc973a50,
        0xfc8249175b3ea06d,
    ],
    [
        0xf18e6b34972dc05a,
        0x3d47f28fc01a69b5,
        0x0e7ba4d158c6932f,
        0xd8a13f42b67c05e9,
    ],
    [
        0xa09e63f51dc7b428,
        0xd709346a285ecbf1,
        0xd6498f30b12c5ae7,
        0x1ad069874fe3b52c,
    ],
    [
        0x7de3069a1285bc4f,
        0xd8b56f03472c1ae9,
        0xa690cb7df13e5284,
        0x3f06aad8945bc72e,
    ],
    [
        0x2c417ab6853fd0e9,
        0xeb2c47d150fa3986,
        0x421bad78f9c5630e,
        0xb8c71e2d6f09a453,
    ],
    [
        0xc1af92680d34e75b,
        0xaf427c9561de0b38,
        0x9ef528c3704a1db6,
        0x432c95fabe17608d,
    ],
    [
        0x4b2ef08d3c975a61,
        0xd0b7491ae35c2f86,
        0x14bdc37eaf680592,
        0x6bd814a7950fe23c,
    ],
    [
        0xd2846fb1a93e50c7,
        0x1fd8a374c56b0e92,
        0x7b419ce206adf358,
        0x21e74a8dfc90356b,
    ],
];

pub(super) fn decrypt(blocks: &mut [[u8; 8]]) {
    let (keys, _) = KEY.as_chunks::<8>();
    let [mut first, second, mut third] = std::array::from_fn(|index| round_keys(keys[index]));
    first.reverse();
    third.reverse();
    for block in blocks {
        // 相邻 DES 阶段的末置换和初置换互为逆操作，可以省去。
        let mut state = permute(qrc_byte_order(u64::from_be_bytes(*block)), 64, &IP);
        for keys in [&third, &second, &first] {
            state = rounds(state, keys);
        }
        *block = qrc_byte_order(permute(state, 64, &FP)).to_be_bytes();
    }
}

fn qrc_byte_order(bits: u64) -> u64 {
    let high = ((bits >> 32) as u32).swap_bytes();
    let low = (bits as u32).swap_bytes();
    (u64::from(high) << 32) | u64::from(low)
}

fn permute(bits: u64, width: u8, positions: &[u8]) -> u64 {
    positions.iter().fold(0, |result, position| {
        (result << 1) | ((bits >> (width - position)) & 1)
    })
}

fn round_keys(key: [u8; 8]) -> [u64; 16] {
    let permuted = permute(qrc_byte_order(u64::from_be_bytes(key)), 64, &PC1);
    let mut left = permuted >> 28;
    let mut right = permuted & 0x0fff_ffff;
    ROTATIONS.map(|shift| {
        left = ((left << shift) | (left >> (28 - shift))) & 0x0fff_ffff;
        right = ((right << shift) | (right >> (28 - shift))) & 0x0fff_ffff;
        // QRC 的右半轮密钥取位比标准 DES 后移一位，最低位之后补零。
        permute(((left << 28) | right) << 1, 57, &PC2)
    })
}

fn rounds(state: u64, keys: &[u64; 16]) -> u64 {
    let mut left = state >> 32;
    let mut right = state & 0xffff_ffff;
    for &key in keys {
        let expanded = permute(right, 32, &E) ^ key;
        let substituted = SBOX.iter().enumerate().fold(0, |value, (index, rows)| {
            let chunk = ((expanded >> (42 - index * 6)) & 63) as usize;
            let row = ((chunk & 32) >> 4) | (chunk & 1);
            let column = (chunk >> 1) & 15;
            (value << 4) | ((rows[row] >> ((15 - column) * 4)) & 15)
        });
        (left, right) = (right, left ^ permute(substituted, 32, &P));
    }
    (right << 32) | left
}
