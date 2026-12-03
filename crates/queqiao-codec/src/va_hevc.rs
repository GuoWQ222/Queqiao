//! H.265 for the VA-API decoder (va_decode.rs): parameter sets and slice segment headers as section 7 of the standard
//! reads them, the reference picture sets and lists of section 8.3, and the buffers VA-API takes. Main and Main 10
//! (4:2:0 at 8 and 10 bits) with I, P and B slices, each picture shown as it is decoded, as encoders for live screens
//! send them (a B slice there refers back only). Tiles, wavefronts, dependent slice segments, long-term pictures and
//! weighted prediction pass through. Pictures shown in another order than decoded, scaling lists and the range,
//! multi-layer, 3D and screen content extensions are refused with the reason; other layers' NAL units are left out.

use std::mem::zeroed;

use crate::va_decode::{Buffer, Codec, Shape};
use crate::va_parse::{Rbsp, Result, bits_for};
use crate::va_sys as sys;

const RADL_N: u8 = 6;
const RASL_N: u8 = 8;
const RASL_R: u8 = 9;
const BLA_W_LP: u8 = 16;
const IDR_W_RADL: u8 = 19;
const IDR_N_LP: u8 = 20;
const CRA: u8 = 21;
const SPS: u8 = 33;
const PPS: u8 = 34;
const END_OF_SEQUENCE: u8 = 36;
const END_OF_STREAM: u8 = 37;
/// The bytes of a slice segment read for its header (entry points make it long with many tiles or rows).
const HEADER_BYTES: usize = 16 * 1024;

/// st_ref_pic_set(): the pictures before and after one, as POC differences, each with whether it may refer to them
/// (UsedByCurrPic), nearest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ShortTermSet {
    pub(crate) before: Vec<(i32, bool)>,
    pub(crate) after: Vec<(i32, bool)>,
}

/// pcm_enabled_flag's parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pcm {
    pub(crate) bit_depth_luma: u32,
    pub(crate) bit_depth_chroma: u32,
    pub(crate) log2_min_cb: u32,
    pub(crate) log2_diff_max_min_cb: u32,
    pub(crate) loop_filter_disabled: bool,
}

/// A sequence parameter set: what decoding needs of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Sps {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// The picture shown: left, top, width, height in luma samples.
    pub(crate) visible: (u32, u32, u32, u32),
    pub(crate) bit_depth: u32,
    pub(crate) log2_max_poc_lsb: u32,
    /// sps_max_dec_pic_buffering_minus1 + 1 and sps_max_num_reorder_pics, of the highest sub-layer.
    pub(crate) max_dec_pic_buffering: u32,
    pub(crate) max_num_reorder: u32,
    pub(crate) log2_min_cb: u32,
    pub(crate) log2_diff_max_min_cb: u32,
    pub(crate) log2_min_tb: u32,
    pub(crate) log2_diff_max_min_tb: u32,
    pub(crate) max_transform_hierarchy_depth_inter: u32,
    pub(crate) max_transform_hierarchy_depth_intra: u32,
    pub(crate) amp: bool,
    pub(crate) sao: bool,
    pub(crate) pcm: Option<Pcm>,
    pub(crate) short_term_sets: Vec<ShortTermSet>,
    /// lt_ref_pic_poc_lsb_sps with used_by_curr_pic_lt_sps_flag, when long-term pictures may be used.
    pub(crate) long_term: Option<Vec<(u32, bool)>>,
    pub(crate) temporal_mvp: bool,
    pub(crate) strong_intra_smoothing: bool,
}

impl Sps {
    /// Reads a sequence parameter set (after the 2-byte NAL header): its id and what it says.
    pub(crate) fn parse(payload: &[u8]) -> Result<(usize, Sps)> {
        let mut r = Rbsp::new(payload, usize::MAX);
        r.u(4)?; // sps_video_parameter_set_id
        let sub_layers_minus1 = r.u(3)?;
        if sub_layers_minus1 > 6 {
            return Err(format!(
                "H.265 sps_max_sub_layers_minus1 {sub_layers_minus1}"
            ));
        }
        r.flag()?; // sps_temporal_id_nesting_flag
        let (profile, compatible) = profile_tier_level(&mut r, sub_layers_minus1)?;
        let compatible_with = |idc: u32| compatible >> (31 - idc) & 1 == 1;
        if !matches!(profile, 1..=3) && !compatible_with(1) && !compatible_with(2) {
            return Err(format!(
                "H.265 profile {profile}: only Main and Main 10 here"
            ));
        }
        let id = r.ue_max(15, "sps_seq_parameter_set_id")? as usize;
        let chroma_format_idc = r.ue_max(3, "chroma_format_idc")?;
        if chroma_format_idc != 1 {
            return Err(format!(
                "H.265 chroma_format_idc {chroma_format_idc}: only 4:2:0 here"
            ));
        }
        let width = r.ue_max(16888, "pic_width_in_luma_samples")?;
        let height = r.ue_max(16888, "pic_height_in_luma_samples")?;
        if width == 0 || height == 0 {
            return Err("an H.265 picture of no size".into());
        }
        let mut visible = (0, 0, width, height);
        if r.flag()? {
            // 4:2:0 crops in steps of two samples.
            let (left, right, top, bottom) = (r.ue()?, r.ue()?, r.ue()?, r.ue()?);
            let across = left.checked_add(right).and_then(|sum| sum.checked_mul(2));
            let down = top.checked_add(bottom).and_then(|sum| sum.checked_mul(2));
            match (across, down) {
                (Some(across), Some(down)) if across < width && down < height => {
                    visible = (left * 2, top * 2, width - across, height - down);
                }
                _ => return Err("an H.265 conformance window larger than the picture".into()),
            }
        }
        let bit_depth = r.ue_max(8, "bit_depth_luma_minus8")? + 8;
        let chroma_depth = r.ue_max(8, "bit_depth_chroma_minus8")? + 8;
        if bit_depth != chroma_depth || !matches!(bit_depth, 8 | 10) {
            return Err(format!(
                "H.265 at {bit_depth} bits (chroma {chroma_depth}): only 8 and 10 here"
            ));
        }
        let log2_max_poc_lsb = r.ue_max(12, "log2_max_pic_order_cnt_lsb_minus4")? + 4;
        let every_layer = r.flag()?;
        let (mut max_dec_pic_buffering, mut max_num_reorder) = (1, 0);
        let lowest = if every_layer { 0 } else { sub_layers_minus1 };
        for _ in lowest..=sub_layers_minus1 {
            max_dec_pic_buffering = r.ue_max(15, "sps_max_dec_pic_buffering_minus1")? + 1;
            max_num_reorder = r.ue_max(15, "sps_max_num_reorder_pics")?;
            r.ue()?; // sps_max_latency_increase_plus1
        }
        let log2_min_cb = r.ue_max(3, "log2_min_luma_coding_block_size_minus3")? + 3;
        let log2_diff_max_min_cb = r.ue_max(3, "log2_diff_max_min_luma_coding_block_size")?;
        if !(4..=6).contains(&(log2_min_cb + log2_diff_max_min_cb)) {
            return Err(format!(
                "H.265 coding tree blocks of {} samples",
                1 << (log2_min_cb + log2_diff_max_min_cb)
            ));
        }
        let log2_min_tb = r.ue_max(3, "log2_min_luma_transform_block_size_minus2")? + 2;
        let log2_diff_max_min_tb = r.ue_max(3, "log2_diff_max_min_luma_transform_block_size")?;
        let max_transform_hierarchy_depth_inter =
            r.ue_max(4, "max_transform_hierarchy_depth_inter")?;
        let max_transform_hierarchy_depth_intra =
            r.ue_max(4, "max_transform_hierarchy_depth_intra")?;
        if r.flag()? {
            return Err("H.265 scaling lists: not here".into());
        }
        let amp = r.flag()?;
        let sao = r.flag()?;
        let pcm = if r.flag()? {
            Some(Pcm {
                bit_depth_luma: r.u(4)? + 1,
                bit_depth_chroma: r.u(4)? + 1,
                log2_min_cb: r.ue_max(2, "log2_min_pcm_luma_coding_block_size_minus3")? + 3,
                log2_diff_max_min_cb: r
                    .ue_max(2, "log2_diff_max_min_pcm_luma_coding_block_size")?,
                loop_filter_disabled: r.flag()?,
            })
        } else {
            None
        };
        let count = r.ue_max(64, "num_short_term_ref_pic_sets")? as usize;
        let mut short_term_sets = Vec::with_capacity(count);
        for index in 0..count {
            let set = short_term_set(&mut r, index, count, &short_term_sets)?;
            short_term_sets.push(set);
        }
        let long_term = if r.flag()? {
            let count = r.ue_max(32, "num_long_term_ref_pics_sps")?;
            let mut pictures = Vec::new();
            for _ in 0..count {
                pictures.push((r.u(log2_max_poc_lsb)?, r.flag()?));
            }
            Some(pictures)
        } else {
            None
        };
        let temporal_mvp = r.flag()?;
        let strong_intra_smoothing = r.flag()?;
        // The video usability information and the extensions after it change nothing here (Main and Main 10
        // leave the range extension off).
        Ok((
            id,
            Sps {
                width,
                height,
                visible,
                bit_depth,
                log2_max_poc_lsb,
                max_dec_pic_buffering,
                max_num_reorder,
                log2_min_cb,
                log2_diff_max_min_cb,
                log2_min_tb,
                log2_diff_max_min_tb,
                max_transform_hierarchy_depth_inter,
                max_transform_hierarchy_depth_intra,
                amp,
                sao,
                pcm,
                short_term_sets,
                long_term,
                temporal_mvp,
                strong_intra_smoothing,
            },
        ))
    }

    /// The picture's width and height in coding tree blocks.
    pub(crate) fn ctbs(&self) -> (u32, u32) {
        let size = 1 << (self.log2_min_cb + self.log2_diff_max_min_cb);
        (self.width.div_ceil(size), self.height.div_ceil(size))
    }
}

/// profile_tier_level(1, sub_layers_minus1): general_profile_idc and the compatibility flags (flag 0 the highest bit).
fn profile_tier_level(r: &mut Rbsp, sub_layers_minus1: u32) -> Result<(u32, u32)> {
    r.u(3)?; // general_profile_space, general_tier_flag
    let profile = r.u(5)?;
    let compatible = r.u(32)?;
    r.skip(48)?; // source and constraint flags
    r.u(8)?; // general_level_idc
    let mut present = Vec::new();
    for _ in 0..sub_layers_minus1 {
        present.push((r.flag()?, r.flag()?));
    }
    if sub_layers_minus1 > 0 {
        r.skip(2 * (8 - sub_layers_minus1) as usize)?;
    }
    for (profile_present, level_present) in present {
        if profile_present {
            r.skip(88)?;
        }
        if level_present {
            r.skip(8)?;
        }
    }
    Ok((profile, compatible))
}

/// st_ref_pic_set(index) (7.3.7, 7.4.8): in the sequence parameter set (`index` below `count`) or a slice's own
/// (`index` equal to `count`), `sets` the sequence parameter set's sets before it.
fn short_term_set(
    r: &mut Rbsp,
    index: usize,
    count: usize,
    sets: &[ShortTermSet],
) -> Result<ShortTermSet> {
    let mut set = ShortTermSet::default();
    if index != 0 && r.flag()? {
        // Predicted from an earlier set, moved by deltaRps.
        let back = if index == count {
            r.ue_max(index as u32 - 1, "delta_idx_minus1")? as usize + 1
        } else {
            1
        };
        let from = &sets[index - back];
        let sign = r.flag()?;
        let magnitude = r.ue_max((1 << 15) - 1, "abs_delta_rps_minus1")? as i32 + 1;
        let delta = if sign { -magnitude } else { magnitude };
        let (negatives, positives) = (from.before.len(), from.after.len());
        // Entry j: the earlier set's pictures before, then after, then its own picture (index negatives + positives).
        let mut used = Vec::new();
        let mut kept = Vec::new();
        for _ in 0..=negatives + positives {
            let used_by_current = r.flag()?;
            used.push(used_by_current);
            kept.push(used_by_current || r.flag()?);
        }
        let own = negatives + positives;
        for j in (0..positives).rev() {
            let poc = from.after[j].0 + delta;
            if poc < 0 && kept[negatives + j] {
                set.before.push((poc, used[negatives + j]));
            }
        }
        if delta < 0 && kept[own] {
            set.before.push((delta, used[own]));
        }
        for j in 0..negatives {
            let poc = from.before[j].0 + delta;
            if poc < 0 && kept[j] {
                set.before.push((poc, used[j]));
            }
        }
        for j in (0..negatives).rev() {
            let poc = from.before[j].0 + delta;
            if poc > 0 && kept[j] {
                set.after.push((poc, used[j]));
            }
        }
        if delta > 0 && kept[own] {
            set.after.push((delta, used[own]));
        }
        for j in 0..positives {
            let poc = from.after[j].0 + delta;
            if poc > 0 && kept[negatives + j] {
                set.after.push((poc, used[negatives + j]));
            }
        }
        if set.before.len() + set.after.len() > 16 {
            return Err("an H.265 reference picture set of more than 16 pictures".into());
        }
        return Ok(set);
    }
    let negatives = r.ue_max(16, "num_negative_pics")?;
    let positives = r.ue_max(16 - negatives, "num_positive_pics")?;
    let mut poc = 0;
    for _ in 0..negatives {
        poc -= r.ue_max((1 << 15) - 1, "delta_poc_s0_minus1")? as i32 + 1;
        set.before.push((poc, r.flag()?));
    }
    poc = 0;
    for _ in 0..positives {
        poc += r.ue_max((1 << 15) - 1, "delta_poc_s1_minus1")? as i32 + 1;
        set.after.push((poc, r.flag()?));
    }
    Ok(set)
}

/// Tiles: their columns and rows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tiles {
    pub(crate) columns: u32,
    pub(crate) rows: u32,
    /// column_width_minus1 + 1 and row_height_minus1 + 1 (all but the last), none when spaced evenly.
    pub(crate) widths: Vec<u32>,
    pub(crate) heights: Vec<u32>,
    pub(crate) loop_filter_across: bool,
}

/// The sizes of `count` tiles over `total` coding tree blocks: evenly (6-3, 6-4), or as `given` with the last taking
/// the rest.
pub(crate) fn spacing(count: u32, given: &[u32], total: u32) -> Vec<u32> {
    if given.is_empty() {
        return (0..count)
            .map(|i| (i + 1) * total / count - i * total / count)
            .collect();
    }
    let mut sizes = given.to_vec();
    sizes.push(total.saturating_sub(given.iter().sum()));
    sizes
}

/// A picture parameter set: what decoding needs of it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pps {
    pub(crate) sps_id: usize,
    pub(crate) dependent_slice_segments: bool,
    pub(crate) output_flag_present: bool,
    pub(crate) num_extra_slice_header_bits: u32,
    pub(crate) sign_data_hiding: bool,
    pub(crate) cabac_init_present: bool,
    /// num_ref_idx_l0_default_active_minus1 + 1, and l1's.
    pub(crate) num_ref_idx_default: [u32; 2],
    pub(crate) init_qp_minus26: i32,
    pub(crate) constrained_intra_pred: bool,
    pub(crate) transform_skip: bool,
    /// diff_cu_qp_delta_depth, when cu_qp_delta_enabled_flag.
    pub(crate) cu_qp_delta_depth: Option<u32>,
    pub(crate) cb_qp_offset: i32,
    pub(crate) cr_qp_offset: i32,
    pub(crate) slice_chroma_qp_offsets_present: bool,
    pub(crate) weighted_pred: bool,
    pub(crate) weighted_bipred: bool,
    pub(crate) transquant_bypass: bool,
    pub(crate) tiles: Option<Tiles>,
    pub(crate) entropy_coding_sync: bool,
    pub(crate) loop_filter_across_slices: bool,
    pub(crate) deblocking_override_enabled: bool,
    pub(crate) deblocking_disabled: bool,
    pub(crate) beta_offset_div2: i32,
    pub(crate) tc_offset_div2: i32,
    pub(crate) lists_modification_present: bool,
    pub(crate) log2_parallel_merge_level: u32,
    pub(crate) slice_header_extension_present: bool,
}

impl Pps {
    /// Reads a picture parameter set (after the 2-byte NAL header): its id and what it says.
    pub(crate) fn parse(payload: &[u8]) -> Result<(usize, Pps)> {
        let mut r = Rbsp::new(payload, usize::MAX);
        let id = r.ue_max(63, "pps_pic_parameter_set_id")? as usize;
        let sps_id = r.ue_max(15, "pps_seq_parameter_set_id")? as usize;
        let dependent_slice_segments = r.flag()?;
        let output_flag_present = r.flag()?;
        let num_extra_slice_header_bits = r.u(3)?;
        let sign_data_hiding = r.flag()?;
        let cabac_init_present = r.flag()?;
        let num_ref_idx_default = [
            r.ue_max(14, "num_ref_idx_l0_default_active_minus1")? + 1,
            r.ue_max(14, "num_ref_idx_l1_default_active_minus1")? + 1,
        ];
        let init_qp_minus26 = r.se()?;
        let constrained_intra_pred = r.flag()?;
        let transform_skip = r.flag()?;
        let cu_qp_delta_depth = if r.flag()? {
            Some(r.ue_max(3, "diff_cu_qp_delta_depth")?)
        } else {
            None
        };
        let cb_qp_offset = r.se()?;
        let cr_qp_offset = r.se()?;
        let slice_chroma_qp_offsets_present = r.flag()?;
        let weighted_pred = r.flag()?;
        let weighted_bipred = r.flag()?;
        let transquant_bypass = r.flag()?;
        let tiles_enabled = r.flag()?;
        let entropy_coding_sync = r.flag()?;
        let tiles = if tiles_enabled {
            // VA-API holds 20 columns and 22 rows.
            let columns = r.ue_max(19, "num_tile_columns_minus1")? + 1;
            let rows = r.ue_max(21, "num_tile_rows_minus1")? + 1;
            let (mut widths, mut heights) = (Vec::new(), Vec::new());
            if !r.flag()? {
                for _ in 1..columns {
                    widths.push(r.ue_max(1 << 12, "column_width_minus1")? + 1);
                }
                for _ in 1..rows {
                    heights.push(r.ue_max(1 << 12, "row_height_minus1")? + 1);
                }
            }
            Some(Tiles {
                columns,
                rows,
                widths,
                heights,
                loop_filter_across: r.flag()?,
            })
        } else {
            None
        };
        let loop_filter_across_slices = r.flag()?;
        let (mut deblocking_override_enabled, mut deblocking_disabled) = (false, false);
        let (mut beta_offset_div2, mut tc_offset_div2) = (0, 0);
        if r.flag()? {
            deblocking_override_enabled = r.flag()?;
            deblocking_disabled = r.flag()?;
            if !deblocking_disabled {
                beta_offset_div2 = r.se()?;
                tc_offset_div2 = r.se()?;
            }
        }
        if r.flag()? {
            return Err("H.265 scaling lists: not here".into());
        }
        let lists_modification_present = r.flag()?;
        let log2_parallel_merge_level = r.ue_max(4, "log2_parallel_merge_level_minus2")? + 2;
        let slice_header_extension_present = r.flag()?;
        if r.flag()? && r.u(4)? != 0 {
            return Err(
                "H.265 range, multi-layer, 3D or screen content extensions: not here".into(),
            );
        }
        Ok((
            id,
            Pps {
                sps_id,
                dependent_slice_segments,
                output_flag_present,
                num_extra_slice_header_bits,
                sign_data_hiding,
                cabac_init_present,
                num_ref_idx_default,
                init_qp_minus26,
                constrained_intra_pred,
                transform_skip,
                cu_qp_delta_depth,
                cb_qp_offset,
                cr_qp_offset,
                slice_chroma_qp_offsets_present,
                weighted_pred,
                weighted_bipred,
                transquant_bypass,
                tiles,
                entropy_coding_sync,
                loop_filter_across_slices,
                deblocking_override_enabled,
                deblocking_disabled,
                beta_offset_div2,
                tc_offset_div2,
                lists_modification_present,
                log2_parallel_merge_level,
                slice_header_extension_present,
            },
        ))
    }
}

/// A long-term picture a slice names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LongTerm {
    pub(crate) poc_lsb: u32,
    pub(crate) used: bool,
    /// DeltaPocMsbCycleLt, when delta_poc_msb_present_flag.
    pub(crate) msb_cycle: Option<u32>,
}

/// An entry's chroma weights: (delta_chroma_weight, ChromaOffset) of Cb and Cr.
pub(crate) type ChromaWeights = [(i32, i32); 2];

/// pred_weight_table(), per list and entry where given: luma (delta_luma_weight, luma_offset), and chroma
/// (delta_chroma_weight, ChromaOffset) of Cb and Cr.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Weights {
    pub(crate) luma_log2_denom: u32,
    pub(crate) chroma_log2_denom: u32,
    pub(crate) luma: [Vec<Option<(i32, i32)>>; 2],
    pub(crate) chroma: [Vec<Option<ChromaWeights>>; 2],
}

/// A slice segment header: what decoding needs of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Slice {
    pub(crate) nal_type: u8,
    pub(crate) temporal_id: u8,
    pub(crate) first: bool,
    pub(crate) pps_id: usize,
    pub(crate) dependent: bool,
    pub(crate) address: u32,
    /// 0 B, 1 P, 2 I.
    pub(crate) slice_type: u32,
    pub(crate) output: bool,
    pub(crate) poc_lsb: u32,
    pub(crate) short_term: ShortTermSet,
    /// The bits of the slice's own st_ref_pic_set (0 when it names one of the sequence's).
    pub(crate) short_term_bits: u32,
    pub(crate) long_term: Vec<LongTerm>,
    pub(crate) temporal_mvp: bool,
    pub(crate) sao_luma: bool,
    pub(crate) sao_chroma: bool,
    /// num_ref_idx_l0_active_minus1 + 1, and l1's (0 where the slice has no such list).
    pub(crate) num_ref_idx: [u32; 2],
    /// list_entry_l0 and list_entry_l1, where the slice changes its lists.
    pub(crate) list_entries: [Option<Vec<u32>>; 2],
    pub(crate) mvd_l1_zero: bool,
    pub(crate) cabac_init: bool,
    pub(crate) collocated_from_l0: bool,
    pub(crate) collocated_ref_idx: u32,
    pub(crate) weights: Option<Weights>,
    pub(crate) five_minus_max_num_merge_cand: u32,
    pub(crate) qp_delta: i32,
    pub(crate) cb_qp_offset: i32,
    pub(crate) cr_qp_offset: i32,
    pub(crate) deblocking_disabled: bool,
    pub(crate) beta_offset_div2: i32,
    pub(crate) tc_offset_div2: i32,
    pub(crate) loop_filter_across_slices: bool,
    pub(crate) entry_points: u32,
    /// The header's bytes with the 2-byte NAL header, the emulation prevention bytes left out (where the data starts,
    /// as VA-API counts it), and how many such bytes the header had.
    pub(crate) header_bytes: u32,
    pub(crate) escapes: u32,
}

impl Slice {
    /// Reads the header of the slice segment `nal` (with its 2-byte header), with the parameter sets it names;
    /// `previous` is the picture's slice segment before it (whose fields a dependent segment takes).
    pub(crate) fn parse(
        nal: &[u8],
        sps: &[Option<Sps>],
        pps: &[Option<Pps>],
        previous: Option<&Slice>,
    ) -> Result<Slice> {
        let nal_type = nal[0] >> 1 & 63;
        let temporal_id = (nal[1] & 7).saturating_sub(1);
        let mut r = Rbsp::new(&nal[2..], HEADER_BYTES);
        let first = r.flag()?;
        if (BLA_W_LP..=23).contains(&nal_type) {
            r.flag()?; // no_output_of_prior_pics_flag: every picture is shown as it is decoded
        }
        let pps_id = r.ue_max(63, "slice_pic_parameter_set_id")? as usize;
        let p = pps[pps_id]
            .as_ref()
            .ok_or_else(|| format!("H.265 slice before its picture parameter set {pps_id}"))?;
        let s = sps[p.sps_id]
            .as_ref()
            .ok_or_else(|| format!("H.265 slice before its sequence parameter set {}", p.sps_id))?;
        let (columns, rows) = s.ctbs();
        let ctbs = columns * rows;
        let (mut dependent, mut address) = (false, 0);
        if !first {
            if p.dependent_slice_segments {
                dependent = r.flag()?;
            }
            address = r.u(bits_for(ctbs))?;
            if address >= ctbs {
                return Err(format!("H.265 slice segment at {address} of {ctbs} blocks"));
            }
        }
        let mut slice = if dependent {
            previous
                .ok_or("an H.265 dependent slice segment before any other")?
                .clone()
        } else {
            independent(&mut r, nal_type, s, p)?
        };
        (slice.nal_type, slice.temporal_id) = (nal_type, temporal_id);
        (slice.first, slice.pps_id, slice.dependent, slice.address) =
            (first, pps_id, dependent, address);
        slice.entry_points = 0;
        if p.tiles.is_some() || p.entropy_coding_sync {
            slice.entry_points =
                r.ue_max(ctbs.min(u32::from(u16::MAX)), "num_entry_point_offsets")?;
            if slice.entry_points > 0 {
                let bits = r.ue_max(31, "offset_len_minus1")? + 1;
                r.skip(slice.entry_points as usize * bits as usize)?;
            }
        }
        if p.slice_header_extension_present {
            let length = r.ue_max(256, "slice_segment_header_extension_length")?;
            r.skip(length as usize * 8)?;
        }
        r.byte_alignment()?;
        let bytes = r.position() / 8;
        slice.header_bytes = 2 + bytes as u32;
        slice.escapes = r.escapes_before(bytes) as u32;
        Ok(slice)
    }
}

/// The fields of an independent slice segment header, from slice_reserved_flag up to the entry points.
fn independent(r: &mut Rbsp, nal_type: u8, s: &Sps, p: &Pps) -> Result<Slice> {
    r.skip(p.num_extra_slice_header_bits as usize)?;
    let slice_type = r.ue_max(2, "slice_type")?;
    let random_access = (BLA_W_LP..=23).contains(&nal_type);
    if random_access && slice_type != 2 {
        return Err("an H.265 random access picture with a P or B slice".into());
    }
    let mut slice = Slice {
        nal_type,
        temporal_id: 0,
        first: true,
        pps_id: 0,
        dependent: false,
        address: 0,
        slice_type,
        output: if p.output_flag_present {
            r.flag()?
        } else {
            true
        },
        poc_lsb: 0,
        short_term: ShortTermSet::default(),
        short_term_bits: 0,
        long_term: Vec::new(),
        temporal_mvp: false,
        sao_luma: false,
        sao_chroma: false,
        num_ref_idx: [0; 2],
        list_entries: [None, None],
        mvd_l1_zero: false,
        cabac_init: false,
        collocated_from_l0: true,
        collocated_ref_idx: 0,
        weights: None,
        five_minus_max_num_merge_cand: 0,
        qp_delta: 0,
        cb_qp_offset: 0,
        cr_qp_offset: 0,
        deblocking_disabled: p.deblocking_disabled,
        beta_offset_div2: p.beta_offset_div2,
        tc_offset_div2: p.tc_offset_div2,
        loop_filter_across_slices: p.loop_filter_across_slices,
        entry_points: 0,
        header_bytes: 0,
        escapes: 0,
    };
    if nal_type != IDR_W_RADL && nal_type != IDR_N_LP {
        slice.poc_lsb = r.u(s.log2_max_poc_lsb)?;
        let sets = &s.short_term_sets;
        if !r.flag()? {
            let start = r.position();
            slice.short_term = short_term_set(r, sets.len(), sets.len(), sets)?;
            slice.short_term_bits = (r.position() - start) as u32;
        } else {
            let index = if sets.len() > 1 {
                r.u(bits_for(sets.len() as u32))? as usize
            } else {
                0
            };
            slice.short_term = sets
                .get(index)
                .ok_or_else(|| format!("H.265 short-term set {index} of {}", sets.len()))?
                .clone();
        }
        if let Some(listed) = &s.long_term {
            let from_sps = if listed.is_empty() {
                0
            } else {
                r.ue_max(listed.len() as u32, "num_long_term_sps")?
            };
            let own = r.ue_max(32, "num_long_term_pics")?;
            let mut cycle = 0;
            for i in 0..from_sps + own {
                let (poc_lsb, used) = if i < from_sps {
                    let index = if listed.len() > 1 {
                        r.u(bits_for(listed.len() as u32))? as usize
                    } else {
                        0
                    };
                    *listed.get(index).ok_or_else(|| {
                        format!("H.265 long-term picture {index} of {}", listed.len())
                    })?
                } else {
                    (r.u(s.log2_max_poc_lsb)?, r.flag()?)
                };
                let present = r.flag()?;
                let delta = if present { r.ue()? } else { 0 };
                cycle = if i == 0 || i == from_sps {
                    delta
                } else {
                    cycle.saturating_add(delta)
                };
                slice.long_term.push(LongTerm {
                    poc_lsb,
                    used,
                    msb_cycle: present.then_some(cycle),
                });
            }
        }
        if s.temporal_mvp {
            slice.temporal_mvp = r.flag()?;
        }
    }
    if s.sao {
        slice.sao_luma = r.flag()?;
        slice.sao_chroma = r.flag()?;
    }
    if slice_type != 2 {
        let b = slice_type == 0;
        slice.num_ref_idx = [
            p.num_ref_idx_default[0],
            if b { p.num_ref_idx_default[1] } else { 0 },
        ];
        if r.flag()? {
            slice.num_ref_idx[0] = r.ue_max(14, "num_ref_idx_l0_active_minus1")? + 1;
            if b {
                slice.num_ref_idx[1] = r.ue_max(14, "num_ref_idx_l1_active_minus1")? + 1;
            }
        }
        let used = slice
            .short_term
            .before
            .iter()
            .chain(&slice.short_term.after)
            .filter(|(_, used)| *used)
            .count()
            + slice
                .long_term
                .iter()
                .filter(|picture| picture.used)
                .count();
        if used == 0 {
            return Err("an H.265 P or B slice with no picture to refer to".into());
        }
        if p.lists_modification_present && used > 1 {
            let bits = bits_for(used as u32);
            for list in 0..if b { 2 } else { 1 } {
                if r.flag()? {
                    let mut entries = Vec::new();
                    for _ in 0..slice.num_ref_idx[list] {
                        let entry = r.u(bits)?;
                        if entry as usize >= used {
                            return Err(format!("H.265 list entry {entry} of {used} pictures"));
                        }
                        entries.push(entry);
                    }
                    slice.list_entries[list] = Some(entries);
                }
            }
        }
        if b {
            slice.mvd_l1_zero = r.flag()?;
        }
        if p.cabac_init_present {
            slice.cabac_init = r.flag()?;
        }
        if slice.temporal_mvp {
            if b {
                slice.collocated_from_l0 = r.flag()?;
            }
            let count = slice.num_ref_idx[usize::from(!slice.collocated_from_l0)];
            if count > 1 {
                slice.collocated_ref_idx = r.ue_max(count - 1, "collocated_ref_idx")?;
            }
        }
        if (p.weighted_pred && !b) || (p.weighted_bipred && b) {
            slice.weights = Some(weights(r, slice.num_ref_idx)?);
        }
        slice.five_minus_max_num_merge_cand = r.ue_max(4, "five_minus_max_num_merge_cand")?;
    }
    slice.qp_delta = r.se()?;
    if p.slice_chroma_qp_offsets_present {
        slice.cb_qp_offset = r.se()?;
        slice.cr_qp_offset = r.se()?;
    }
    if p.deblocking_override_enabled && r.flag()? {
        slice.deblocking_disabled = r.flag()?;
        if !slice.deblocking_disabled {
            slice.beta_offset_div2 = r.se()?;
            slice.tc_offset_div2 = r.se()?;
        }
    }
    if p.loop_filter_across_slices
        && (slice.sao_luma || slice.sao_chroma || !slice.deblocking_disabled)
    {
        slice.loop_filter_across_slices = r.flag()?;
    }
    Ok(slice)
}

/// pred_weight_table() (7.3.6.3) of 4:2:0 at 8 or 10 bits, `counts` entries in lists 0 and 1.
fn weights(r: &mut Rbsp, counts: [u32; 2]) -> Result<Weights> {
    let luma_log2_denom = r.ue_max(7, "luma_log2_weight_denom")?;
    let chroma_log2_denom = luma_log2_denom as i32 + r.se()?;
    if !(0..=7).contains(&chroma_log2_denom) {
        return Err(format!(
            "H.265 chroma weight denominator 2^{chroma_log2_denom}"
        ));
    }
    let mut weights = Weights {
        luma_log2_denom,
        chroma_log2_denom: chroma_log2_denom as u32,
        ..Default::default()
    };
    for (list, &count) in counts.iter().enumerate() {
        let mut luma_flags = Vec::new();
        for _ in 0..count {
            luma_flags.push(r.flag()?);
        }
        let mut chroma_flags = Vec::new();
        for _ in 0..count {
            chroma_flags.push(r.flag()?);
        }
        for (&luma, &chroma) in luma_flags.iter().zip(&chroma_flags) {
            weights.luma[list].push(if luma { Some((r.se()?, r.se()?)) } else { None });
            weights.chroma[list].push(if chroma {
                let mut pairs = [(0, 0); 2];
                for pair in &mut pairs {
                    let delta_weight = r.se()?;
                    let delta_offset = r.se()?;
                    // 7-56, the offsets at 8 bits' precision (high_precision_offsets_enabled_flag is 0).
                    let weight = (1 << chroma_log2_denom) + delta_weight;
                    let offset = (128 - ((128 * weight) >> chroma_log2_denom) + delta_offset)
                        .clamp(-128, 127);
                    *pair = (delta_weight, offset);
                }
                Some(pairs)
            } else {
                None
            });
        }
    }
    Ok(weights)
}

/// A reference picture: its surface, POC and whether it is long-term.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Reference {
    pub(crate) surface: sys::VASurfaceID,
    pub(crate) poc: i32,
    pub(crate) long_term: bool,
}

/// A picture's reference picture set (8.3.2): the pictures it may refer to, and the ones kept only for later pictures.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ReferenceSet {
    pub(crate) before: Vec<Reference>,
    pub(crate) after: Vec<Reference>,
    pub(crate) long_term: Vec<Reference>,
    pub(crate) kept: Vec<Reference>,
}

impl ReferenceSet {
    /// Every picture in it, with the flags VA-API gives each.
    fn frames(&self) -> Vec<(Reference, u32)> {
        let flag = |pictures: &[Reference], flag: u32| -> Vec<(Reference, u32)> {
            pictures.iter().map(|&picture| (picture, flag)).collect()
        };
        let mut frames = flag(&self.before, sys::VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE);
        frames.extend(flag(&self.after, sys::VA_PICTURE_HEVC_RPS_ST_CURR_AFTER));
        frames.extend(flag(
            &self.long_term,
            sys::VA_PICTURE_HEVC_RPS_LT_CURR | sys::VA_PICTURE_HEVC_LONG_TERM_REFERENCE,
        ));
        for &picture in &self.kept {
            let long_term = if picture.long_term {
                sys::VA_PICTURE_HEVC_LONG_TERM_REFERENCE
            } else {
                0
            };
            frames.push((picture, long_term));
        }
        frames
    }
}

/// RefPicList0 and RefPicList1 of a slice (8.3.4), from its picture's reference picture set.
pub(crate) fn lists(set: &ReferenceSet, slice: &Slice) -> Result<[Vec<Reference>; 2]> {
    let mut lists = [Vec::new(), Vec::new()];
    let total = set.before.len() + set.after.len() + set.long_term.len();
    for (list, out) in lists.iter_mut().enumerate() {
        let count = slice.num_ref_idx[list] as usize;
        if count == 0 {
            continue;
        }
        if total == 0 {
            return Err("an H.265 slice refers to pictures its set does not have".into());
        }
        let (near, far) = if list == 0 {
            (&set.before, &set.after)
        } else {
            (&set.after, &set.before)
        };
        let order: Vec<Reference> = near
            .iter()
            .chain(far)
            .chain(&set.long_term)
            .copied()
            .collect();
        let temporary: Vec<Reference> = order
            .iter()
            .cycle()
            .take(count.max(total))
            .copied()
            .collect();
        for index in 0..count {
            let entry = match &slice.list_entries[list] {
                Some(entries) => entries[index] as usize,
                None => index,
            };
            out.push(temporary[entry]);
        }
    }
    Ok(lists)
}

/// An access unit's picture, read and waiting to be decoded.
pub(crate) struct Pending<'a> {
    sps: Sps,
    pps: Pps,
    /// The slice segments with their NAL units (2-byte header on, start code off).
    slices: Vec<(Slice, &'a [u8])>,
    poc: i32,
    set: ReferenceSet,
    shown: bool,
    /// A random access picture that starts decoding afresh (NoRaslOutputFlag).
    fresh: bool,
}

/// The decoding state of an H.265 stream: its parameter sets and reference pictures.
pub(crate) struct Hevc {
    sps: Vec<Option<Sps>>,
    pps: Vec<Option<Pps>>,
    references: Vec<Reference>,
    /// The POC of prevTid0Pic (8.3.1).
    previous_poc: i32,
    /// Whether a random access picture has started the stream (pictures before one are left out).
    started: bool,
    /// Whether the pictures that skip the last random access picture's predecessors (RASL) are left out.
    skip_rasl: bool,
    /// The POC of the last picture shown since the last random access picture.
    last_shown: Option<i32>,
}

impl Hevc {
    pub(crate) fn new() -> Hevc {
        Hevc {
            sps: vec![None; 16],
            pps: vec![None; 64],
            references: Vec::new(),
            previous_poc: 0,
            started: false,
            skip_rasl: false,
            last_shown: None,
        }
    }
}

impl Codec for Hevc {
    type Pending<'a> = Pending<'a>;

    /// Forgets the reference pictures: the next picture decoded is a random access picture.
    fn reset(&mut self) {
        self.references.clear();
        self.started = false;
    }

    /// The surfaces the reference pictures are in.
    fn held(&self) -> Vec<sys::VASurfaceID> {
        self.references.iter().map(|r| r.surface).collect()
    }

    /// Reads an access unit: the parameter sets in it are kept; its slice segments, if any, are the picture to decode
    /// (none before the first random access picture, nor RASL pictures that cannot be decoded after one), and the
    /// references its set leaves out stop being references.
    fn read<'a>(&mut self, data: &'a [u8]) -> Result<Option<Pending<'a>>> {
        let mut slices: Vec<(Slice, &'a [u8])> = Vec::new();
        for nal in crate::sps::nal_units(data) {
            if nal.len() < 3 {
                continue;
            }
            let nal_type = nal[0] >> 1 & 63;
            if (nal[0] & 1) << 5 | nal[1] >> 3 != 0 {
                continue; // another layer's
            }
            match nal_type {
                SPS => {
                    let (id, sps) = Sps::parse(&nal[2..])?;
                    self.sps[id] = Some(sps);
                }
                PPS => {
                    let (id, pps) = Pps::parse(&nal[2..])?;
                    self.pps[id] = Some(pps);
                }
                END_OF_SEQUENCE | END_OF_STREAM => self.started = false,
                // Before the first random access picture slices are left out (their parameter sets may not have
                // come).
                0..=9 if !self.started => {}
                0..=9 | BLA_W_LP..=CRA => {
                    let previous = slices.last().map(|(slice, _)| slice);
                    let slice = Slice::parse(nal, &self.sps, &self.pps, previous)?;
                    slices.push((slice, nal));
                }
                _ => {}
            }
        }
        let Some((first, _)) = slices.first() else {
            return Ok(None);
        };
        let nal_type = first.nal_type;
        let random_access = (BLA_W_LP..=CRA).contains(&nal_type);
        if !self.started && !random_access {
            return Ok(None);
        }
        if !first.first {
            return Err("an H.265 picture without its first slice segment".into());
        }
        if slices[1..].iter().any(|(slice, _)| slice.first) {
            return Err("two H.265 pictures in one frame".into());
        }
        let idr = nal_type == IDR_W_RADL || nal_type == IDR_N_LP;
        let fresh = random_access && (nal_type != CRA || !self.started);
        if random_access {
            self.skip_rasl = fresh;
            self.last_shown = None;
        }
        if (nal_type == RASL_N || nal_type == RASL_R) && self.skip_rasl {
            return Ok(None);
        }
        let pps = self.pps[first.pps_id]
            .clone()
            .ok_or("H.265 picture parameter set gone")?;
        let sps = self.sps[pps.sps_id]
            .clone()
            .ok_or("H.265 sequence parameter set gone")?;
        // 8.3.1: the POC, its high part carried on from the last picture of temporal layer 0.
        let max_lsb = 1i32 << sps.log2_max_poc_lsb;
        let lsb = first.poc_lsb as i32;
        let msb = if fresh {
            0
        } else {
            let previous_lsb = self.previous_poc & (max_lsb - 1);
            let previous_msb = self.previous_poc - previous_lsb;
            if lsb < previous_lsb && previous_lsb - lsb >= max_lsb / 2 {
                previous_msb + max_lsb
            } else if lsb > previous_lsb && lsb - previous_lsb > max_lsb / 2 {
                previous_msb - max_lsb
            } else {
                previous_msb
            }
        };
        let poc = msb.wrapping_add(lsb);
        if fresh {
            self.references.clear();
        }
        let set = if idr {
            ReferenceSet::default()
        } else {
            reference_set(&self.references, &sps, first, poc)?
        };
        self.references = set
            .before
            .iter()
            .chain(&set.after)
            .chain(&set.long_term)
            .chain(&set.kept)
            .copied()
            .collect();
        let shown = first.output;
        if let Some(last) = self.last_shown
            && shown
            && poc < last
        {
            return Err(format!(
                "H.265 picture {poc} after {last}: pictures shown out of decoding order are not decoded here"
            ));
        }
        Ok(Some(Pending {
            sps,
            pps,
            slices,
            poc,
            set,
            shown,
            fresh,
        }))
    }

    /// The stream's shape at this picture.
    fn shape(&self, pending: &Pending) -> Result<Shape> {
        let sps = &pending.sps;
        let ten_bit = sps.bit_depth == 10;
        Ok(Shape {
            profiles: vec![if ten_bit {
                sys::VAProfile_VAProfileHEVCMain10
            } else {
                sys::VAProfile_VAProfileHEVCMain
            }],
            ten_bit,
            coded: (sps.width, sps.height),
            visible: sps.visible,
            references: sps.max_dec_pic_buffering,
            keyframe: pending.fresh,
        })
    }

    /// The buffers that decode the picture into `surface`: its parameters, then each slice segment's parameters and
    /// data.
    fn buffers<'a>(
        &self,
        pending: &Self::Pending<'a>,
        surface: sys::VASurfaceID,
    ) -> Result<Vec<Buffer<'a>>> {
        let (sps, pps) = (&pending.sps, &pending.pps);
        let first = &pending.slices[0].0;
        let frames = pending.set.frames();
        if frames.len() > 15 {
            return Err(format!(
                "{} H.265 reference pictures (VA-API takes 15)",
                frames.len()
            ));
        }
        let mut picture: sys::VAPictureParameterBufferHEVC = unsafe { zeroed() };
        picture.CurrPic = va_picture(surface, pending.poc, 0);
        for (index, slot) in picture.ReferenceFrames.iter_mut().enumerate() {
            *slot = match frames.get(index) {
                Some(&(reference, flags)) => va_picture(reference.surface, reference.poc, flags),
                None => va_picture(sys::VA_INVALID_SURFACE, 0, sys::VA_PICTURE_HEVC_INVALID),
            };
        }
        picture.pic_width_in_luma_samples = sps.width as u16;
        picture.pic_height_in_luma_samples = sps.height as u16;
        let fields = unsafe { &mut picture.pic_fields.bits };
        fields.set_chroma_format_idc(1);
        fields.set_pcm_enabled_flag(sps.pcm.is_some().into());
        fields.set_transform_skip_enabled_flag(pps.transform_skip.into());
        fields.set_amp_enabled_flag(sps.amp.into());
        fields.set_strong_intra_smoothing_enabled_flag(sps.strong_intra_smoothing.into());
        fields.set_sign_data_hiding_enabled_flag(pps.sign_data_hiding.into());
        fields.set_constrained_intra_pred_flag(pps.constrained_intra_pred.into());
        fields.set_cu_qp_delta_enabled_flag(pps.cu_qp_delta_depth.is_some().into());
        fields.set_weighted_pred_flag(pps.weighted_pred.into());
        fields.set_weighted_bipred_flag(pps.weighted_bipred.into());
        fields.set_transquant_bypass_enabled_flag(pps.transquant_bypass.into());
        fields.set_tiles_enabled_flag(pps.tiles.is_some().into());
        fields.set_entropy_coding_sync_enabled_flag(pps.entropy_coding_sync.into());
        fields.set_pps_loop_filter_across_slices_enabled_flag(pps.loop_filter_across_slices.into());
        fields.set_loop_filter_across_tiles_enabled_flag(
            pps.tiles
                .as_ref()
                .is_some_and(|tiles| tiles.loop_filter_across)
                .into(),
        );
        fields.set_pcm_loop_filter_disabled_flag(
            sps.pcm.is_some_and(|pcm| pcm.loop_filter_disabled).into(),
        );
        fields.set_NoPicReorderingFlag((sps.max_num_reorder == 0).into());
        picture.sps_max_dec_pic_buffering_minus1 = (sps.max_dec_pic_buffering - 1) as u8;
        picture.bit_depth_luma_minus8 = (sps.bit_depth - 8) as u8;
        picture.bit_depth_chroma_minus8 = (sps.bit_depth - 8) as u8;
        if let Some(pcm) = sps.pcm {
            picture.pcm_sample_bit_depth_luma_minus1 = (pcm.bit_depth_luma - 1) as u8;
            picture.pcm_sample_bit_depth_chroma_minus1 = (pcm.bit_depth_chroma - 1) as u8;
            picture.log2_min_pcm_luma_coding_block_size_minus3 = (pcm.log2_min_cb - 3) as u8;
            picture.log2_diff_max_min_pcm_luma_coding_block_size = pcm.log2_diff_max_min_cb as u8;
        }
        picture.log2_min_luma_coding_block_size_minus3 = (sps.log2_min_cb - 3) as u8;
        picture.log2_diff_max_min_luma_coding_block_size = sps.log2_diff_max_min_cb as u8;
        picture.log2_min_transform_block_size_minus2 = (sps.log2_min_tb - 2) as u8;
        picture.log2_diff_max_min_transform_block_size = sps.log2_diff_max_min_tb as u8;
        picture.max_transform_hierarchy_depth_inter = sps.max_transform_hierarchy_depth_inter as u8;
        picture.max_transform_hierarchy_depth_intra = sps.max_transform_hierarchy_depth_intra as u8;
        picture.init_qp_minus26 = pps.init_qp_minus26 as i8;
        picture.diff_cu_qp_delta_depth = pps.cu_qp_delta_depth.unwrap_or(0) as u8;
        picture.pps_cb_qp_offset = pps.cb_qp_offset as i8;
        picture.pps_cr_qp_offset = pps.cr_qp_offset as i8;
        picture.log2_parallel_merge_level_minus2 = (pps.log2_parallel_merge_level - 2) as u8;
        if let Some(tiles) = &pps.tiles {
            let (columns, rows) = sps.ctbs();
            let widths = spacing(tiles.columns, &tiles.widths, columns);
            let heights = spacing(tiles.rows, &tiles.heights, rows);
            picture.num_tile_columns_minus1 = (tiles.columns - 1) as u8;
            picture.num_tile_rows_minus1 = (tiles.rows - 1) as u8;
            for (slot, width) in picture.column_width_minus1.iter_mut().zip(widths) {
                *slot = width.saturating_sub(1) as u16;
            }
            for (slot, height) in picture.row_height_minus1.iter_mut().zip(heights) {
                *slot = height.saturating_sub(1) as u16;
            }
        }
        let fields = unsafe { &mut picture.slice_parsing_fields.bits };
        fields.set_lists_modification_present_flag(pps.lists_modification_present.into());
        fields.set_long_term_ref_pics_present_flag(sps.long_term.is_some().into());
        fields.set_sps_temporal_mvp_enabled_flag(sps.temporal_mvp.into());
        fields.set_cabac_init_present_flag(pps.cabac_init_present.into());
        fields.set_output_flag_present_flag(pps.output_flag_present.into());
        fields.set_dependent_slice_segments_enabled_flag(pps.dependent_slice_segments.into());
        fields.set_pps_slice_chroma_qp_offsets_present_flag(
            pps.slice_chroma_qp_offsets_present.into(),
        );
        fields.set_sample_adaptive_offset_enabled_flag(sps.sao.into());
        fields.set_deblocking_filter_override_enabled_flag(pps.deblocking_override_enabled.into());
        fields.set_pps_disable_deblocking_filter_flag(pps.deblocking_disabled.into());
        fields.set_slice_segment_header_extension_present_flag(
            pps.slice_header_extension_present.into(),
        );
        let nal_type = first.nal_type;
        fields.set_RapPicFlag((BLA_W_LP..=CRA).contains(&nal_type).into());
        fields.set_IdrPicFlag((nal_type == IDR_W_RADL || nal_type == IDR_N_LP).into());
        fields.set_IntraPicFlag(
            pending
                .slices
                .iter()
                .all(|(slice, _)| slice.slice_type == 2)
                .into(),
        );
        picture.log2_max_pic_order_cnt_lsb_minus4 = (sps.log2_max_poc_lsb - 4) as u8;
        picture.num_short_term_ref_pic_sets = sps.short_term_sets.len() as u8;
        picture.num_long_term_ref_pic_sps = sps.long_term.as_ref().map_or(0, Vec::len) as u8;
        picture.num_ref_idx_l0_default_active_minus1 = (pps.num_ref_idx_default[0] - 1) as u8;
        picture.num_ref_idx_l1_default_active_minus1 = (pps.num_ref_idx_default[1] - 1) as u8;
        picture.pps_beta_offset_div2 = pps.beta_offset_div2 as i8;
        picture.pps_tc_offset_div2 = pps.tc_offset_div2 as i8;
        picture.num_extra_slice_header_bits = pps.num_extra_slice_header_bits as u8;
        picture.st_rps_bits = first.short_term_bits;
        let mut buffers = vec![Buffer::of(
            sys::VABufferType_VAPictureParameterBufferType,
            picture,
        )];
        let last = pending.slices.len() - 1;
        for (index, (slice, nal)) in pending.slices.iter().enumerate() {
            let lists = lists(&pending.set, slice)?;
            let parameters = slice_parameters(slice, nal.len(), &lists, &frames, index == last);
            buffers.push(Buffer::of(
                sys::VABufferType_VASliceParameterBufferType,
                parameters,
            ));
            buffers.push(Buffer::data(sys::VABufferType_VASliceDataBufferType, nal));
        }
        Ok(buffers)
    }

    /// After the picture is decoded into `surface`: it becomes a short-term reference (8.3.2), and the next POC's
    /// base. Whether it is shown.
    fn decoded(&mut self, pending: Pending, surface: sys::VASurfaceID) -> bool {
        let first = &pending.slices[0].0;
        self.references.push(Reference {
            surface,
            poc: pending.poc,
            long_term: false,
        });
        // prevTid0Pic: of temporal layer 0, not RADL, RASL or a sub-layer non-reference picture.
        let nal_type = first.nal_type;
        let leading = (RADL_N..=RASL_R).contains(&nal_type);
        let sub_layer_non_reference = nal_type <= 14 && nal_type.is_multiple_of(2);
        if first.temporal_id == 0 && !leading && !sub_layer_non_reference {
            self.previous_poc = pending.poc;
        }
        if pending.shown {
            self.last_shown = Some(pending.poc);
        }
        self.started = true;
        pending.shown
    }
}

/// The reference picture set of a picture at `poc` (8.3.2): the long-term pictures found by their POC (or its low
/// bits), then the short-term ones by theirs.
fn reference_set(
    references: &[Reference],
    sps: &Sps,
    slice: &Slice,
    poc: i32,
) -> Result<ReferenceSet> {
    let max_lsb = 1i32 << sps.log2_max_poc_lsb;
    let mut set = ReferenceSet::default();
    for long_term in &slice.long_term {
        let (wanted, whole) = match long_term.msb_cycle {
            Some(cycle) => (
                (long_term.poc_lsb as i32)
                    .wrapping_add(poc)
                    .wrapping_sub((cycle as i32).wrapping_mul(max_lsb))
                    .wrapping_sub(poc & (max_lsb - 1)),
                true,
            ),
            None => (long_term.poc_lsb as i32, false),
        };
        let found = references.iter().find(|r| {
            if whole {
                r.poc == wanted
            } else {
                r.poc & (max_lsb - 1) == wanted
            }
        });
        match found {
            Some(&picture) => {
                let picture = Reference {
                    long_term: true,
                    ..picture
                };
                if long_term.used {
                    set.long_term.push(picture);
                } else {
                    set.kept.push(picture);
                }
            }
            None if long_term.used => {
                return Err(format!("H.265 long-term picture {wanted} is missing"));
            }
            None => {}
        }
    }
    let long_terms: Vec<sys::VASurfaceID> = set
        .long_term
        .iter()
        .chain(&set.kept)
        .map(|picture| picture.surface)
        .collect();
    for (pictures, near) in [
        (&slice.short_term.before, true),
        (&slice.short_term.after, false),
    ] {
        for &(delta, used) in pictures {
            let wanted = poc.wrapping_add(delta);
            let found = references
                .iter()
                .find(|r| !r.long_term && r.poc == wanted && !long_terms.contains(&r.surface));
            match found {
                Some(&picture) if used && near => set.before.push(picture),
                Some(&picture) if used => set.after.push(picture),
                Some(&picture) => set.kept.push(picture),
                None if used => return Err(format!("H.265 picture {wanted} is missing")),
                None => {}
            }
        }
    }
    Ok(set)
}

/// A slice segment's parameters for VA-API: its lists as places in the picture's reference frames.
fn slice_parameters(
    slice: &Slice,
    size: usize,
    lists: &[Vec<Reference>; 2],
    frames: &[(Reference, u32)],
    last: bool,
) -> sys::VASliceParameterBufferHEVC {
    let mut parameters: sys::VASliceParameterBufferHEVC = unsafe { zeroed() };
    parameters.slice_data_size = size as u32;
    parameters.slice_data_flag = sys::VA_SLICE_DATA_FLAG_ALL;
    parameters.slice_data_byte_offset = slice.header_bytes;
    parameters.slice_segment_address = slice.address;
    parameters.RefPicList = [[0xFF; 15]; 2];
    for (places, list) in parameters.RefPicList.iter_mut().zip(lists) {
        for (place, picture) in places.iter_mut().zip(list) {
            *place = frames
                .iter()
                .position(|(frame, _)| frame.surface == picture.surface)
                .map_or(0xFF, |index| index as u8);
        }
    }
    let fields = unsafe { &mut parameters.LongSliceFlags.fields };
    fields.set_LastSliceOfPic(last.into());
    fields.set_dependent_slice_segment_flag(slice.dependent.into());
    fields.set_slice_type(slice.slice_type);
    fields.set_slice_sao_luma_flag(slice.sao_luma.into());
    fields.set_slice_sao_chroma_flag(slice.sao_chroma.into());
    fields.set_mvd_l1_zero_flag(slice.mvd_l1_zero.into());
    fields.set_cabac_init_flag(slice.cabac_init.into());
    fields.set_slice_temporal_mvp_enabled_flag(slice.temporal_mvp.into());
    fields.set_slice_deblocking_filter_disabled_flag(slice.deblocking_disabled.into());
    fields.set_collocated_from_l0_flag(slice.collocated_from_l0.into());
    fields.set_slice_loop_filter_across_slices_enabled_flag(slice.loop_filter_across_slices.into());
    parameters.collocated_ref_idx = if slice.temporal_mvp {
        slice.collocated_ref_idx as u8
    } else {
        0xFF
    };
    parameters.num_ref_idx_l0_active_minus1 = slice.num_ref_idx[0].saturating_sub(1) as u8;
    parameters.num_ref_idx_l1_active_minus1 = slice.num_ref_idx[1].saturating_sub(1) as u8;
    parameters.slice_qp_delta = slice.qp_delta as i8;
    parameters.slice_cb_qp_offset = slice.cb_qp_offset as i8;
    parameters.slice_cr_qp_offset = slice.cr_qp_offset as i8;
    parameters.slice_beta_offset_div2 = slice.beta_offset_div2 as i8;
    parameters.slice_tc_offset_div2 = slice.tc_offset_div2 as i8;
    if let Some(weights) = &slice.weights {
        parameters.luma_log2_weight_denom = weights.luma_log2_denom as u8;
        parameters.delta_chroma_log2_weight_denom =
            (weights.chroma_log2_denom as i32 - weights.luma_log2_denom as i32) as i8;
        let p = &mut parameters;
        for (list, (luma_weights, luma_offsets, chroma_weights, chroma_offsets)) in [
            (
                &mut p.delta_luma_weight_l0,
                &mut p.luma_offset_l0,
                &mut p.delta_chroma_weight_l0,
                &mut p.ChromaOffsetL0,
            ),
            (
                &mut p.delta_luma_weight_l1,
                &mut p.luma_offset_l1,
                &mut p.delta_chroma_weight_l1,
                &mut p.ChromaOffsetL1,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            for (index, luma) in weights.luma[list].iter().enumerate().take(15) {
                if let Some((weight, offset)) = *luma {
                    luma_weights[index] = weight as i8;
                    luma_offsets[index] = offset as i8;
                }
            }
            for (index, chroma) in weights.chroma[list].iter().enumerate().take(15) {
                if let Some(pairs) = chroma {
                    for (plane, &(weight, offset)) in pairs.iter().enumerate() {
                        chroma_weights[index][plane] = weight as i8;
                        chroma_offsets[index][plane] = offset as i8;
                    }
                }
            }
        }
    }
    parameters.five_minus_max_num_merge_cand = slice.five_minus_max_num_merge_cand as u8;
    parameters.num_entry_point_offsets = slice.entry_points as u16;
    parameters.slice_data_num_emu_prevn_bytes = slice.escapes as u16;
    parameters
}

fn va_picture(surface: sys::VASurfaceID, poc: i32, flags: u32) -> sys::VAPictureHEVC {
    let mut picture: sys::VAPictureHEVC = unsafe { zeroed() };
    picture.picture_id = surface;
    picture.pic_order_cnt = poc;
    picture.flags = flags;
    picture
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::va_bits::{BitWriter, HevcBlocks, HevcStream, HevcTools};

    /// An access unit of `stream`: its parameter sets before an IDR picture, then a slice segment header and a byte
    /// of data; with the header's length after the start code.
    fn unit(stream: &HevcStream, idr: bool, poc: u32) -> (Vec<u8>, usize) {
        let mut data = Vec::new();
        if idr {
            data.extend(stream.vps().0);
            data.extend(stream.sps().0);
            data.extend(stream.pps().0);
        }
        let (slice, _) = stream.slice_header(idr, poc);
        let length = slice.len() - 4;
        data.extend(slice);
        data.push(0x80);
        (data, length)
    }

    /// The encoder's streams (8 and 10 bits, P slices or B slices standing for them, its tools on and off) read
    /// through 300 pictures: the wrap of the POC's low bits, each picture referring to the one before.
    #[test]
    fn our_encoders_streams_read_with_one_reference() {
        let all = HevcTools {
            amp: true,
            sao: true,
            temporal_mvp: true,
            cu_qp_delta: true,
            sign_data_hiding: true,
            transform_skip: true,
            p_as_b: false,
        };
        for (ten_bit, tools) in [
            (false, HevcTools::default()),
            (true, all),
            (
                false,
                HevcTools {
                    p_as_b: true,
                    ..all
                },
            ),
        ] {
            let stream = HevcStream::new(
                ten_bit,
                (1920, 1080),
                (1920, 1088),
                (HevcBlocks::default(), tools),
                60,
                10_000_000,
            );
            let mut hevc = Hevc::new();
            assert!(hevc.read(&unit(&stream, false, 3).0).unwrap().is_none());
            for count in 0..300u32 {
                let idr = count == 0;
                let (data, length) = unit(&stream, idr, count);
                let pending = hevc.read(&data).unwrap().unwrap();
                let slice = &pending.slices[0].0;
                assert_eq!(
                    (slice.header_bytes + slice.escapes) as usize,
                    length,
                    "{count}"
                );
                assert_eq!(pending.poc, count as i32);
                let slice_type = match (idr, tools.p_as_b) {
                    (true, _) => 2,
                    (false, true) => 0,
                    (false, false) => 1,
                };
                assert_eq!(slice.slice_type, slice_type);
                let shape = hevc.shape(&pending).unwrap();
                assert_eq!(
                    (shape.ten_bit, shape.coded, shape.visible),
                    (ten_bit, (1920, 1088), (0, 0, 1920, 1080))
                );
                assert_eq!((shape.references, shape.keyframe), (2, idr));
                let lists = lists(&pending.set, slice).unwrap();
                if idr {
                    assert!(lists[0].is_empty() && lists[1].is_empty());
                } else {
                    let previous = Reference {
                        surface: (count - 1) % 3,
                        poc: count as i32 - 1,
                        long_term: false,
                    };
                    assert_eq!(lists[0], vec![previous]);
                    let list1 = if tools.p_as_b {
                        vec![previous]
                    } else {
                        Vec::new()
                    };
                    assert_eq!(lists[1], list1);
                    assert_eq!(
                        pending.set.frames(),
                        vec![(previous, sys::VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE)]
                    );
                }
                assert_eq!(hevc.buffers(&pending, count % 3).unwrap().len(), 3);
                assert!(hevc.decoded(pending, count % 3));
                assert_eq!(hevc.held().last(), Some(&(count % 3)));
            }
            // A picture missing: the next one's reference is not there.
            let (data, _) = unit(&stream, false, 301);
            assert!(matches!(hevc.read(&data), Err(error) if error.contains("missing")));
        }
    }

    /// Short-term sets: given outright, predicted from the one before (in the sequence parameter set), and from an
    /// earlier one (in a slice).
    #[test]
    fn short_term_sets_read_and_predict() {
        let mut w = BitWriter::new();
        // Set 0: the pictures 1 and 3 back, both used.
        w.ue(2);
        w.ue(0);
        w.ue(0);
        w.bit(true);
        w.ue(1);
        w.bit(true);
        // Set 1: set 0 moved one back (delta_rps_sign 1, abs_delta_rps_minus1 0); of (1 back, 3 back, set 0's
        // picture): used, kept only, used.
        w.bit(true);
        w.bit(true);
        w.ue(0);
        for flag in [true, false, true, true] {
            w.bit(flag);
        }
        // A slice's set: from set 0 (delta_idx_minus1 1) moved two on, every picture used.
        w.bit(true);
        w.ue(1);
        w.bit(false);
        w.ue(1);
        for _ in 0..3 {
            w.bit(true);
        }
        w.trailing();
        let mut r = Rbsp::new(w.bytes(), usize::MAX);
        let first = short_term_set(&mut r, 0, 2, &[]).unwrap();
        assert_eq!(first.before, vec![(-1, true), (-3, true)]);
        assert!(first.after.is_empty());
        let second = short_term_set(&mut r, 1, 2, std::slice::from_ref(&first)).unwrap();
        assert_eq!(second.before, vec![(-1, true), (-2, true), (-4, false)]);
        assert!(second.after.is_empty());
        let sets = [first, second];
        let own = short_term_set(&mut r, 2, 2, &sets).unwrap();
        assert_eq!(own.before, vec![(-1, true)]);
        assert_eq!(own.after, vec![(1, true), (2, true)]);
    }

    /// Weights: luma as given, chroma's offset derived from its weight (7-56).
    #[test]
    fn weights_derive_the_chroma_offsets() {
        let mut w = BitWriter::new();
        w.ue(6); // luma_log2_weight_denom
        w.se(-2); // delta_chroma_log2_weight_denom
        // List 0, two entries: their luma flags, chroma flags, then the values.
        for flag in [true, false, false, true] {
            w.bit(flag);
        }
        w.se(3);
        w.se(-2);
        for value in [0, 5, -8, -100] {
            w.se(value);
        }
        // List 1, one entry with neither.
        w.bit(false);
        w.bit(false);
        w.trailing();
        let weights = weights(&mut Rbsp::new(w.bytes(), usize::MAX), [2, 1]).unwrap();
        assert_eq!((weights.luma_log2_denom, weights.chroma_log2_denom), (6, 4));
        assert_eq!(weights.luma, [vec![Some((3, -2)), None], vec![None]]);
        assert_eq!(
            weights.chroma,
            [vec![None, Some([(0, 5), (-8, -36)])], vec![None]]
        );
    }

    #[test]
    fn tiles_are_spaced_evenly_or_as_given() {
        assert_eq!(spacing(3, &[], 10), [3, 3, 4]);
        assert_eq!(spacing(3, &[2, 3], 10), [2, 3, 5]);
        assert_eq!(spacing(1, &[], 7), [7]);
    }

    fn picture(surface: u32, poc: i32, long_term: bool) -> Reference {
        Reference {
            surface,
            poc,
            long_term,
        }
    }

    /// The lists repeat the set's pictures (before, after, long-term; list 1 after first) up to their length, and
    /// take the slice's entries; VA-API's frames carry which part of the set each picture is in.
    #[test]
    fn lists_cycle_through_the_set_and_take_its_entries() {
        let set = ReferenceSet {
            before: vec![picture(1, 9, false), picture(2, 8, false)],
            after: vec![picture(3, 12, false)],
            long_term: vec![picture(4, 2, true)],
            kept: vec![picture(5, 7, false)],
        };
        let surfaces = |list: &[Reference]| list.iter().map(|r| r.surface).collect::<Vec<_>>();
        let mut slice = Slice {
            num_ref_idx: [5, 2],
            ..Slice::default()
        };
        let both = lists(&set, &slice).unwrap();
        assert_eq!(surfaces(&both[0][..]), [1, 2, 3, 4, 1]);
        assert_eq!(surfaces(&both[1][..]), [3, 1]);
        slice.list_entries[0] = Some(vec![3, 0, 0, 2, 1]);
        assert_eq!(
            surfaces(&lists(&set, &slice).unwrap()[0][..]),
            [4, 1, 1, 3, 2]
        );
        let flags: Vec<u32> = set.frames().iter().map(|(_, flags)| *flags).collect();
        assert_eq!(
            flags,
            [
                sys::VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE,
                sys::VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE,
                sys::VA_PICTURE_HEVC_RPS_ST_CURR_AFTER,
                sys::VA_PICTURE_HEVC_RPS_LT_CURR | sys::VA_PICTURE_HEVC_LONG_TERM_REFERENCE,
                0
            ]
        );
        let parameters = slice_parameters(&slice, 10, &both, &set.frames(), true);
        assert_eq!(&parameters.RefPicList[0][..6], &[0, 1, 2, 3, 0, 0xFF]);
        assert_eq!(&parameters.RefPicList[1][..3], &[2, 0, 0xFF]);
    }

    /// A set finds long-term pictures by their POC's low bits (or the whole POC), short-term ones by their POC, and
    /// leaves the rest out; a picture it uses that is not there is an error.
    #[test]
    fn reference_sets_find_their_pictures() {
        let sps = Sps {
            log2_max_poc_lsb: 4,
            ..Sps::default()
        };
        let references = [
            picture(1, 20, false),
            picture(2, 21, false),
            picture(3, 5, false),
            picture(4, 18, false),
            picture(6, 3, false),
        ];
        let mut slice = Slice::default();
        slice.short_term.before = vec![(-1, true), (-4, false)];
        slice.long_term = vec![LongTerm {
            poc_lsb: 3,
            used: true,
            msb_cycle: None,
        }];
        let set = reference_set(&references, &sps, &slice, 22).unwrap();
        assert_eq!(set.before, [picture(2, 21, false)]);
        assert_eq!(set.long_term, [picture(6, 3, true)]);
        assert_eq!(set.kept, [picture(4, 18, false)]);
        assert!(set.after.is_empty());
        // The whole POC, where two pictures share the low bits (5 and 21): 5 is a cycle of 16 back from 22's.
        slice.long_term[0] = LongTerm {
            poc_lsb: 5,
            used: false,
            msb_cycle: Some(1),
        };
        let set = reference_set(&references, &sps, &slice, 22).unwrap();
        assert_eq!(set.kept, [picture(3, 5, true), picture(4, 18, false)]);
        slice.short_term.before = vec![(-3, true)];
        assert!(reference_set(&references, &sps, &slice, 22).is_err());
    }
}
