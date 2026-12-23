//! Minimal Annex-B NAL unit parsing (to extract SPS/PPS/VPS parameter sets).

use crate::config::Codec;

/// Iterate NAL unit payloads (without start codes) in an Annex-B byte stream.
pub fn split_annexb(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new(); // (payload_start, startcode_start)
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let sc = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((i + 3, sc));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (k, &(p, _)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map(|&(_, sc)| sc).unwrap_or(data.len());
        if end > p {
            out.push(&data[p..end]);
        }
    }
    out
}

pub fn nal_type(codec: Codec, nal: &[u8]) -> u8 {
    match codec {
        Codec::H264 => nal.first().map(|b| b & 0x1f).unwrap_or(0),
        Codec::Hevc => nal.first().map(|b| (b >> 1) & 0x3f).unwrap_or(0),
    }
}

fn is_param_set(codec: Codec, t: u8) -> bool {
    match codec {
        Codec::H264 => t == 7 || t == 8,            // SPS, PPS
        Codec::Hevc => (32..=34).contains(&t),      // VPS, SPS, PPS
    }
}

/// Extract parameter sets from a keyframe as an Annex-B blob
/// (the format Media Foundation expects in `MF_MT_MPEG_SEQUENCE_HEADER`).
pub fn extract_parameter_sets(codec: Codec, data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for nal in split_annexb(data) {
        if is_param_set(codec, nal_type(codec, nal)) {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_mixed_start_codes() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9];
        let n = split_annexb(&d);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9, 9][..]]);
    }

    #[test]
    fn extracts_h264_sps_pps() {
        let d = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9];
        let ps = extract_parameter_sets(Codec::H264, &d).unwrap();
        assert_eq!(ps, vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]);
    }

    #[test]
    fn extracts_hevc_vps_sps_pps() {
        // VPS=32 (0x40), SPS=33 (0x42), PPS=34 (0x44), IDR=19 (0x26)
        let d = [0, 0, 0, 1, 0x40, 1, 0, 0, 0, 1, 0x42, 1, 0, 0, 0, 1, 0x44, 1, 0, 0, 0, 1, 0x26, 1];
        let ps = extract_parameter_sets(Codec::Hevc, &d).unwrap();
        assert_eq!(split_annexb(&ps).len(), 3);
    }

    #[test]
    fn none_without_param_sets() {
        assert!(extract_parameter_sets(Codec::H264, &[0, 0, 1, 0x41, 1, 2]).is_none());
    }
}
