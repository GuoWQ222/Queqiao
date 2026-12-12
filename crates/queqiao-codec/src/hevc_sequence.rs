//! Main/Main 10 sequence parameters used by the VA decoder and HDR presentation.
use crate::va_parse::{Rbsp, Result};

fn vui_hdr(r: &mut Rbsp) -> Result<bool> {
    if !r.flag()? {
        return Ok(false);
    } // vui_parameters_present_flag
    if r.flag()? && r.u(8)? == 255 {
        r.skip(32)?;
    } // extended sample aspect ratio
    if r.flag()? {
        r.flag()?;
    } // overscan
    if !r.flag()? {
        return Ok(false);
    } // video_signal_type_present_flag
    r.skip(3)?;
    let full_range = r.flag()?;
    Ok(!full_range && r.flag()? && r.u(8)? == 9 && r.u(8)? == 16 && r.u(8)? == 9)
}

/// The active colour description of a HEVC random-access picture.
pub fn hevc_hdr_pq(data: &[u8]) -> bool {
    crate::sps::nal_units(data)
        .into_iter()
        .find(|nal| nal.len() >= 3 && (nal[0] >> 1) & 63 == 33)
        .and_then(|nal| Sps::parse(&nal[2..]).ok())
        .is_some_and(|(_, sps)| sps.hdr_pq)
}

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
    pub(crate) hdr_pq: bool,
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
        let hdr_pq = bit_depth == 10 && vui_hdr(&mut r).unwrap_or(false);
        Ok((
            id,
            Sps {
                width,
                height,
                visible,
                bit_depth,
                hdr_pq,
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
pub(crate) fn short_term_set(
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
