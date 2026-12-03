//! H.264 for the VA-API decoder (va_decode.rs): parameter sets and slice headers as section 7 of the standard reads
//! them, the reference pictures as section 8.2 keeps them (order counts, marking, list 0), and the buffers VA-API takes.
//! What screens are sent as: progressive 4:2:0 at 8 bits, I and P slices, each picture shown as it is decoded. B, SP
//! and SI slices, fields, slice groups, scaling matrices and other depths are refused with the reason.

use std::mem::zeroed;

use crate::va_decode::{Buffer, Codec, Shape};
use crate::va_parse::{Rbsp, Result};
use crate::va_sys as sys;

const NAL_SLICE: u8 = 1;
const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;
/// The bytes of a slice read for its header: a few dozen, with lists, weights and markings some hundreds at most.
const HEADER_BYTES: usize = 2048;

/// A sequence parameter set: what decoding needs of it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sps {
    pub(crate) profile_idc: u8,
    pub(crate) level_idc: u8,
    pub(crate) log2_max_frame_num: u32,
    pub(crate) poc_type: u32,
    pub(crate) log2_max_poc_lsb: u32,
    pub(crate) delta_pic_order_always_zero: bool,
    pub(crate) offset_for_non_ref_pic: i32,
    pub(crate) offset_for_top_to_bottom_field: i32,
    pub(crate) offset_for_ref_frame: Vec<i32>,
    pub(crate) max_num_ref_frames: u32,
    pub(crate) gaps_allowed: bool,
    pub(crate) width_mbs: u32,
    pub(crate) height_mbs: u32,
    pub(crate) direct_8x8_inference: bool,
    /// The picture shown: left, top, width, height in luma samples.
    pub(crate) visible: (u32, u32, u32, u32),
}

impl Sps {
    /// Reads a sequence parameter set (after the NAL header byte): its id and what it says.
    pub(crate) fn parse(payload: &[u8]) -> Result<(usize, Sps)> {
        let mut r = Rbsp::new(payload, usize::MAX);
        let profile_idc = r.u(8)? as u8;
        r.u(8)?; // constraint_set flags, reserved bits
        let level_idc = r.u(8)? as u8;
        let id = r.ue_max(31, "seq_parameter_set_id")? as usize;
        if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile_idc) {
            let chroma_format_idc = r.ue()?;
            if chroma_format_idc != 1 {
                return Err(format!(
                    "H.264 chroma_format_idc {chroma_format_idc}: only 4:2:0 here"
                ));
            }
            let (luma, chroma) = (r.ue()?, r.ue()?);
            if luma != 0 || chroma != 0 {
                return Err(format!(
                    "H.264 at {} bits: only 8 here",
                    luma.max(chroma) + 8
                ));
            }
            if r.flag()? {
                return Err("H.264 lossless (qpprime_y_zero_transform_bypass): not here".into());
            }
            if r.flag()? {
                return Err("H.264 scaling matrices: not here".into());
            }
        }
        let log2_max_frame_num = r.ue_max(12, "log2_max_frame_num_minus4")? + 4;
        let poc_type = r.ue_max(2, "pic_order_cnt_type")?;
        let mut sps = Sps {
            profile_idc,
            level_idc,
            log2_max_frame_num,
            poc_type,
            log2_max_poc_lsb: 0,
            delta_pic_order_always_zero: false,
            offset_for_non_ref_pic: 0,
            offset_for_top_to_bottom_field: 0,
            offset_for_ref_frame: Vec::new(),
            max_num_ref_frames: 0,
            gaps_allowed: false,
            width_mbs: 0,
            height_mbs: 0,
            direct_8x8_inference: false,
            visible: (0, 0, 0, 0),
        };
        if poc_type == 0 {
            sps.log2_max_poc_lsb = r.ue_max(12, "log2_max_pic_order_cnt_lsb_minus4")? + 4;
        } else if poc_type == 1 {
            sps.delta_pic_order_always_zero = r.flag()?;
            sps.offset_for_non_ref_pic = r.se()?;
            sps.offset_for_top_to_bottom_field = r.se()?;
            for _ in 0..r.ue_max(255, "num_ref_frames_in_pic_order_cnt_cycle")? {
                sps.offset_for_ref_frame.push(r.se()?);
            }
        }
        sps.max_num_ref_frames = r.ue_max(16, "max_num_ref_frames")?;
        sps.gaps_allowed = r.flag()?;
        sps.width_mbs = r.ue_max(1023, "pic_width_in_mbs_minus1")? + 1;
        sps.height_mbs = r.ue_max(1023, "pic_height_in_map_units_minus1")? + 1;
        if !r.flag()? {
            return Err("H.264 fields (interlaced): not here".into());
        }
        sps.direct_8x8_inference = r.flag()?;
        let (width, height) = (sps.width_mbs * 16, sps.height_mbs * 16);
        sps.visible = (0, 0, width, height);
        if r.flag()? {
            // 4:2:0 frames crop in steps of two samples.
            let (left, right, top, bottom) = (r.ue()?, r.ue()?, r.ue()?, r.ue()?);
            let across = left.checked_add(right).and_then(|sum| sum.checked_mul(2));
            let down = top.checked_add(bottom).and_then(|sum| sum.checked_mul(2));
            match (across, down) {
                (Some(across), Some(down)) if across < width && down < height => {
                    sps.visible = (left * 2, top * 2, width - across, height - down);
                }
                _ => return Err("an H.264 crop larger than the picture".into()),
            }
        }
        Ok((id, sps))
    }
}

/// A picture parameter set: what decoding needs of it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pps {
    pub(crate) sps_id: usize,
    pub(crate) entropy_coding_mode: bool,
    pub(crate) bottom_field_pic_order_in_frame_present: bool,
    /// num_ref_idx_l0_default_active_minus1 + 1.
    pub(crate) num_ref_idx_l0_default: u32,
    pub(crate) weighted_pred: bool,
    pub(crate) weighted_bipred_idc: u32,
    pub(crate) pic_init_qp_minus26: i32,
    pub(crate) pic_init_qs_minus26: i32,
    pub(crate) chroma_qp_index_offset: i32,
    pub(crate) deblocking_filter_control_present: bool,
    pub(crate) constrained_intra_pred: bool,
    pub(crate) redundant_pic_cnt_present: bool,
    pub(crate) transform_8x8_mode: bool,
    pub(crate) second_chroma_qp_index_offset: i32,
}

impl Pps {
    /// Reads a picture parameter set (after the NAL header byte): its id and what it says.
    pub(crate) fn parse(payload: &[u8]) -> Result<(usize, Pps)> {
        let mut r = Rbsp::new(payload, usize::MAX);
        let id = r.ue_max(255, "pic_parameter_set_id")? as usize;
        let sps_id = r.ue_max(31, "seq_parameter_set_id")? as usize;
        let entropy_coding_mode = r.flag()?;
        let bottom_field_pic_order_in_frame_present = r.flag()?;
        if r.ue()? != 0 {
            return Err("H.264 slice groups: not here".into());
        }
        let num_ref_idx_l0_default = r.ue_max(31, "num_ref_idx_l0_default_active_minus1")? + 1;
        r.ue_max(31, "num_ref_idx_l1_default_active_minus1")?;
        let weighted_pred = r.flag()?;
        let weighted_bipred_idc = r.u(2)?;
        let pic_init_qp_minus26 = r.se()?;
        let pic_init_qs_minus26 = r.se()?;
        let chroma_qp_index_offset = r.se()?;
        let mut pps = Pps {
            sps_id,
            entropy_coding_mode,
            bottom_field_pic_order_in_frame_present,
            num_ref_idx_l0_default,
            weighted_pred,
            weighted_bipred_idc,
            pic_init_qp_minus26,
            pic_init_qs_minus26,
            chroma_qp_index_offset,
            deblocking_filter_control_present: r.flag()?,
            constrained_intra_pred: r.flag()?,
            redundant_pic_cnt_present: r.flag()?,
            transform_8x8_mode: false,
            second_chroma_qp_index_offset: chroma_qp_index_offset,
        };
        if r.more_data() {
            pps.transform_8x8_mode = r.flag()?;
            if r.flag()? {
                return Err("H.264 scaling matrices: not here".into());
            }
            pps.second_chroma_qp_index_offset = r.se()?;
        }
        Ok((id, pps))
    }
}

/// A memory management control operation (dec_ref_pic_marking).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mmco {
    /// 1: the short-term picture `difference_of_pic_nums_minus1` + 1 back stops being a reference.
    ForgetShort(u32),
    /// 2: the long-term picture `long_term_pic_num` stops being a reference.
    ForgetLong(u32),
    /// 3: a short-term picture (as 1) becomes long-term, at `long_term_frame_idx`.
    ShortToLong(u32, u32),
    /// 4: `max_long_term_frame_idx_plus1`.
    MaxLong(u32),
    /// 5: no picture is a reference any more, and this one starts the counts again.
    ForgetAll,
    /// 6: this picture becomes long-term, at `long_term_frame_idx`.
    CurrentToLong(u32),
}

/// pred_weight_table for list 0.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Weights {
    pub(crate) luma_log2_denom: u32,
    pub(crate) chroma_log2_denom: u32,
    /// Per entry of list 0, (weight, offset) where the slice gives them.
    pub(crate) luma: Vec<Option<(i32, i32)>>,
    pub(crate) chroma: Vec<Option<[(i32, i32); 2]>>,
}

/// A slice header: what decoding needs of it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Slice {
    pub(crate) nal_ref_idc: u8,
    pub(crate) idr: bool,
    pub(crate) first_mb: u32,
    /// slice_type % 5: 0 P, 2 I.
    pub(crate) slice_type: u32,
    pub(crate) pps_id: usize,
    pub(crate) frame_num: u32,
    pub(crate) idr_pic_id: u32,
    pub(crate) poc_lsb: u32,
    pub(crate) delta_poc_bottom: i32,
    pub(crate) delta_poc: [i32; 2],
    pub(crate) redundant_pic_cnt: u32,
    /// num_ref_idx_l0_active_minus1 + 1 (P slices).
    pub(crate) num_ref_idx_l0: u32,
    /// ref_pic_list_modification of list 0: (modification_of_pic_nums_idc, the number after it).
    pub(crate) modifications: Vec<(u32, u32)>,
    pub(crate) weights: Option<Weights>,
    pub(crate) long_term_reference: bool,
    /// adaptive_ref_pic_marking: the operations, when the slice gives them (else the sliding window).
    pub(crate) mmcos: Option<Vec<Mmco>>,
    pub(crate) cabac_init_idc: u32,
    pub(crate) qp_delta: i32,
    pub(crate) disable_deblocking_filter_idc: u32,
    pub(crate) alpha_c0_offset_div2: i32,
    pub(crate) beta_offset_div2: i32,
    /// The header's bits with the NAL header byte, the emulation prevention bytes left out: where the slice's data
    /// starts, as VA-API counts it.
    pub(crate) header_bits: usize,
}

impl Slice {
    /// Reads the header of the slice `nal` (with its header byte), with the parameter sets it names.
    pub(crate) fn parse(nal: &[u8], sps: &[Option<Sps>], pps: &[Option<Pps>]) -> Result<Slice> {
        let nal_ref_idc = nal[0] >> 5 & 3;
        let idr = nal[0] & 31 == NAL_IDR;
        let mut r = Rbsp::new(&nal[1..], HEADER_BYTES);
        let first_mb = r.ue()?;
        let slice_type = r.ue_max(9, "slice_type")? % 5;
        match slice_type {
            0 | 2 => {}
            1 => return Err("H.264 B slices: not here".into()),
            _ => return Err("H.264 SP and SI slices: not here".into()),
        }
        if idr && slice_type != 2 {
            return Err("an H.264 IDR picture with a P slice".into());
        }
        let pps_id = r.ue_max(255, "pic_parameter_set_id")? as usize;
        let p = pps[pps_id]
            .as_ref()
            .ok_or_else(|| format!("H.264 slice before its picture parameter set {pps_id}"))?;
        let s = sps[p.sps_id]
            .as_ref()
            .ok_or_else(|| format!("H.264 slice before its sequence parameter set {}", p.sps_id))?;
        let frame_num = r.u(s.log2_max_frame_num)?;
        let mut slice = Slice {
            nal_ref_idc,
            idr,
            first_mb,
            slice_type,
            pps_id,
            frame_num,
            idr_pic_id: if idr { r.ue()? } else { 0 },
            poc_lsb: 0,
            delta_poc_bottom: 0,
            delta_poc: [0; 2],
            redundant_pic_cnt: 0,
            num_ref_idx_l0: 0,
            modifications: Vec::new(),
            weights: None,
            long_term_reference: false,
            mmcos: None,
            cabac_init_idc: 0,
            qp_delta: 0,
            disable_deblocking_filter_idc: 0,
            alpha_c0_offset_div2: 0,
            beta_offset_div2: 0,
            header_bits: 0,
        };
        if s.poc_type == 0 {
            slice.poc_lsb = r.u(s.log2_max_poc_lsb)?;
            if p.bottom_field_pic_order_in_frame_present {
                slice.delta_poc_bottom = r.se()?;
            }
        }
        if s.poc_type == 1 && !s.delta_pic_order_always_zero {
            slice.delta_poc[0] = r.se()?;
            if p.bottom_field_pic_order_in_frame_present {
                slice.delta_poc[1] = r.se()?;
            }
        }
        if p.redundant_pic_cnt_present {
            slice.redundant_pic_cnt = r.ue_max(127, "redundant_pic_cnt")?;
        }
        if slice_type == 0 {
            slice.num_ref_idx_l0 = p.num_ref_idx_l0_default;
            if r.flag()? {
                slice.num_ref_idx_l0 = r.ue_max(31, "num_ref_idx_l0_active_minus1")? + 1;
            }
            if r.flag()? {
                loop {
                    let idc = r.ue_max(3, "modification_of_pic_nums_idc")?;
                    if idc == 3 {
                        break;
                    }
                    slice.modifications.push((idc, r.ue()?));
                    if slice.modifications.len() > slice.num_ref_idx_l0 as usize {
                        return Err("more H.264 list modifications than entries".into());
                    }
                }
            }
            if p.weighted_pred {
                slice.weights = Some(weights(&mut r, slice.num_ref_idx_l0)?);
            }
        }
        if nal_ref_idc != 0 {
            if idr {
                r.flag()?; // no_output_of_prior_pics_flag: every picture is shown as it is decoded
                slice.long_term_reference = r.flag()?;
            } else if r.flag()? {
                let mut mmcos = Vec::new();
                loop {
                    mmcos.push(match r.ue_max(6, "memory_management_control_operation")? {
                        0 => break,
                        1 => Mmco::ForgetShort(r.ue()?),
                        2 => Mmco::ForgetLong(r.ue()?),
                        3 => Mmco::ShortToLong(r.ue()?, r.ue()?),
                        4 => Mmco::MaxLong(r.ue()?),
                        5 => Mmco::ForgetAll,
                        _ => Mmco::CurrentToLong(r.ue()?),
                    });
                    if mmcos.len() > 66 {
                        return Err("too many H.264 marking operations".into());
                    }
                }
                slice.mmcos = Some(mmcos);
            }
        }
        if p.entropy_coding_mode && slice_type != 2 {
            slice.cabac_init_idc = r.ue_max(2, "cabac_init_idc")?;
        }
        slice.qp_delta = r.se()?;
        if p.deblocking_filter_control_present {
            slice.disable_deblocking_filter_idc = r.ue_max(2, "disable_deblocking_filter_idc")?;
            if slice.disable_deblocking_filter_idc != 1 {
                slice.alpha_c0_offset_div2 = r.se()?;
                slice.beta_offset_div2 = r.se()?;
            }
        }
        slice.header_bits = 8 + r.position();
        Ok(slice)
    }
}

/// pred_weight_table() of a P slice with `count` entries in list 0 (4:2:0).
fn weights(r: &mut Rbsp, count: u32) -> Result<Weights> {
    let mut weights = Weights {
        luma_log2_denom: r.ue_max(7, "luma_log2_weight_denom")?,
        chroma_log2_denom: r.ue_max(7, "chroma_log2_weight_denom")?,
        ..Default::default()
    };
    for _ in 0..count {
        weights.luma.push(if r.flag()? {
            Some((r.se()?, r.se()?))
        } else {
            None
        });
        weights.chroma.push(if r.flag()? {
            Some([(r.se()?, r.se()?), (r.se()?, r.se()?)])
        } else {
            None
        });
    }
    Ok(weights)
}

/// A reference picture: its surface, and what the lists and order counts need of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Reference {
    pub(crate) surface: sys::VASurfaceID,
    pub(crate) frame_num: u32,
    /// TopFieldOrderCnt, BottomFieldOrderCnt.
    pub(crate) poc: (i64, i64),
    /// LongTermFrameIdx of a long-term reference.
    pub(crate) long_term: Option<u32>,
}

/// What the next picture's order counts and the frame_num check take from the ones before (8.2.1).
#[derive(Clone, Copy, Debug, Default)]
struct Previous {
    /// prevPicOrderCntMsb and prevPicOrderCntLsb: of the last reference picture (order count type 0).
    poc_msb: i64,
    poc_lsb: i64,
    /// prevFrameNumOffset and prevFrameNum: of the last picture (types 1 and 2).
    frame_num_offset: i64,
    frame_num: u32,
    /// PrevRefFrameNum.
    ref_frame_num: u32,
}

/// An access unit's picture, read and waiting to be decoded.
pub(crate) struct Pending<'a> {
    sps: Sps,
    pps: Pps,
    /// The slices with their NAL units (header byte on, start code off).
    slices: Vec<(Slice, &'a [u8])>,
    /// TopFieldOrderCnt and BottomFieldOrderCnt.
    poc: (i64, i64),
    /// PicOrderCntMsb (type 0) and FrameNumOffset (types 1, 2): what the next picture starts from.
    poc_msb: i64,
    frame_num_offset: i64,
}

/// The decoding state of an H.264 stream: its parameter sets and reference pictures.
pub(crate) struct H264 {
    sps: Vec<Option<Sps>>,
    pps: Vec<Option<Pps>>,
    references: Vec<Reference>,
    /// MaxLongTermFrameIdx + 1 (0: no long-term frame indices).
    max_long_term: u32,
    previous: Previous,
    /// Whether an IDR picture has started the stream (pictures before one are left out).
    started: bool,
}

impl H264 {
    pub(crate) fn new() -> H264 {
        H264 {
            sps: vec![None; 32],
            pps: vec![None; 256],
            references: Vec::new(),
            max_long_term: 0,
            previous: Previous::default(),
            started: false,
        }
    }
}

impl Codec for H264 {
    type Pending<'a> = Pending<'a>;

    /// Forgets the reference pictures: the next picture decoded is an IDR picture.
    fn reset(&mut self) {
        self.references.clear();
        self.started = false;
    }

    /// The surfaces the reference pictures are in.
    fn held(&self) -> Vec<sys::VASurfaceID> {
        self.references.iter().map(|r| r.surface).collect()
    }

    /// Reads an access unit: the parameter sets in it are kept; its slices, if any, are the picture to decode (none
    /// before the first IDR picture).
    fn read<'a>(&mut self, data: &'a [u8]) -> Result<Option<Pending<'a>>> {
        let mut slices = Vec::new();
        for nal in crate::sps::nal_units(data) {
            let Some(&header) = nal.first() else {
                continue;
            };
            match header & 31 {
                NAL_SPS => {
                    let (id, sps) = Sps::parse(&nal[1..])?;
                    self.sps[id] = Some(sps);
                }
                NAL_PPS => {
                    let (id, pps) = Pps::parse(&nal[1..])?;
                    self.pps[id] = Some(pps);
                }
                // Before the first IDR picture slices are left out (their parameter sets may not have come).
                NAL_SLICE if !self.started => {}
                NAL_SLICE | NAL_IDR => {
                    let slice = Slice::parse(nal, &self.sps, &self.pps)?;
                    // Redundant copies of a slice are for decoders that lost the first.
                    if slice.redundant_pic_cnt == 0 {
                        slices.push((slice, nal));
                    }
                }
                _ => {}
            }
        }
        let Some((first, _)) = slices.first() else {
            return Ok(None);
        };
        if !first.idr && !self.started {
            return Ok(None);
        }
        let same_picture = |slice: &Slice| {
            (
                slice.idr,
                slice.frame_num,
                slice.pps_id,
                slice.nal_ref_idc == 0,
                slice.poc_lsb,
            ) == (
                first.idr,
                first.frame_num,
                first.pps_id,
                first.nal_ref_idc == 0,
                first.poc_lsb,
            )
        };
        if !slices.iter().all(|(slice, _)| same_picture(slice)) {
            return Err("two H.264 pictures in one frame".into());
        }
        let pps = self.pps[first.pps_id]
            .clone()
            .ok_or("H.264 picture parameter set gone")?;
        let sps = self.sps[pps.sps_id]
            .clone()
            .ok_or("H.264 sequence parameter set gone")?;
        let max_frame_num = 1u32 << sps.log2_max_frame_num;
        if first.idr {
            // 8.2.5.1: an IDR picture leaves no reference picture.
            self.references.clear();
        } else {
            let previous = self.previous.ref_frame_num;
            if first.frame_num != previous && first.frame_num != (previous + 1) % max_frame_num {
                return Err(format!(
                    "H.264 frame_num {} after {previous}: a picture is missing",
                    first.frame_num
                ));
            }
        }
        let (poc, poc_msb, frame_num_offset) = order(&sps, first, &self.previous);
        Ok(Some(Pending {
            sps,
            pps,
            slices,
            poc,
            poc_msb,
            frame_num_offset,
        }))
    }

    /// The stream's shape at this picture.
    fn shape(&self, pending: &Pending) -> Result<Shape> {
        let sps = &pending.sps;
        let profiles = match sps.profile_idc {
            66 => vec![
                sys::VAProfile_VAProfileH264ConstrainedBaseline,
                sys::VAProfile_VAProfileH264Main,
                sys::VAProfile_VAProfileH264High,
            ],
            77 => vec![
                sys::VAProfile_VAProfileH264Main,
                sys::VAProfile_VAProfileH264High,
            ],
            100 | 110 | 122 | 244 => vec![sys::VAProfile_VAProfileH264High],
            other => return Err(format!("H.264 profile {other}: not here")),
        };
        Ok(Shape {
            profiles,
            ten_bit: false,
            coded: (sps.width_mbs * 16, sps.height_mbs * 16),
            visible: sps.visible,
            references: sps.max_num_ref_frames.max(1),
            keyframe: pending.slices[0].0.idr,
        })
    }

    /// The buffers that decode the picture into `surface`: its parameters, the (flat) scaling lists, then each slice's
    /// parameters and data.
    fn buffers<'a>(
        &self,
        pending: &Self::Pending<'a>,
        surface: sys::VASurfaceID,
    ) -> Result<Vec<Buffer<'a>>> {
        let (sps, pps) = (&pending.sps, &pending.pps);
        let first = &pending.slices[0].0;
        let mut current = va_picture(&Reference {
            surface,
            frame_num: first.frame_num,
            poc: pending.poc,
            long_term: None,
        });
        if first.nal_ref_idc == 0 {
            current.flags = 0;
        }
        let mut picture: sys::VAPictureParameterBufferH264 = unsafe { zeroed() };
        picture.CurrPic = current;
        for (index, slot) in picture.ReferenceFrames.iter_mut().enumerate() {
            *slot = self.references.get(index).map_or(none(), va_picture);
        }
        picture.picture_width_in_mbs_minus1 = (sps.width_mbs - 1) as u16;
        picture.picture_height_in_mbs_minus1 = (sps.height_mbs - 1) as u16;
        picture.num_ref_frames = sps.max_num_ref_frames as u8;
        let fields = unsafe { &mut picture.seq_fields.bits };
        fields.set_chroma_format_idc(1);
        fields.set_gaps_in_frame_num_value_allowed_flag(sps.gaps_allowed.into());
        fields.set_frame_mbs_only_flag(1);
        fields.set_direct_8x8_inference_flag(sps.direct_8x8_inference.into());
        fields.set_MinLumaBiPredSize8x8((sps.level_idc >= 31).into());
        fields.set_log2_max_frame_num_minus4(sps.log2_max_frame_num - 4);
        fields.set_pic_order_cnt_type(sps.poc_type);
        fields.set_log2_max_pic_order_cnt_lsb_minus4(sps.log2_max_poc_lsb.saturating_sub(4));
        fields.set_delta_pic_order_always_zero_flag(sps.delta_pic_order_always_zero.into());
        picture.pic_init_qp_minus26 = pps.pic_init_qp_minus26 as i8;
        picture.pic_init_qs_minus26 = pps.pic_init_qs_minus26 as i8;
        picture.chroma_qp_index_offset = pps.chroma_qp_index_offset as i8;
        picture.second_chroma_qp_index_offset = pps.second_chroma_qp_index_offset as i8;
        let fields = unsafe { &mut picture.pic_fields.bits };
        fields.set_entropy_coding_mode_flag(pps.entropy_coding_mode.into());
        fields.set_weighted_pred_flag(pps.weighted_pred.into());
        fields.set_weighted_bipred_idc(pps.weighted_bipred_idc);
        fields.set_transform_8x8_mode_flag(pps.transform_8x8_mode.into());
        fields.set_constrained_intra_pred_flag(pps.constrained_intra_pred.into());
        fields.set_pic_order_present_flag(pps.bottom_field_pic_order_in_frame_present.into());
        fields.set_deblocking_filter_control_present_flag(
            pps.deblocking_filter_control_present.into(),
        );
        fields.set_redundant_pic_cnt_present_flag(pps.redundant_pic_cnt_present.into());
        fields.set_reference_pic_flag((first.nal_ref_idc != 0).into());
        picture.frame_num = first.frame_num as u16;
        let mut buffers = vec![
            Buffer::of(sys::VABufferType_VAPictureParameterBufferType, picture),
            Buffer::of(
                sys::VABufferType_VAIQMatrixBufferType,
                sys::VAIQMatrixBufferH264 {
                    ScalingList4x4: [[16; 16]; 6],
                    ScalingList8x8: [[16; 64]; 2],
                    va_reserved: Default::default(),
                },
            ),
        ];
        for (slice, nal) in &pending.slices {
            let list = if slice.slice_type == 0 {
                list0(&self.references, sps, slice)?
            } else {
                Vec::new()
            };
            let parameters = slice_parameters(slice, nal.len(), &list);
            buffers.push(Buffer::of(
                sys::VABufferType_VASliceParameterBufferType,
                parameters,
            ));
            buffers.push(Buffer::data(sys::VABufferType_VASliceDataBufferType, nal));
        }
        Ok(buffers)
    }

    /// After the picture is decoded into `surface`: marks the reference pictures (8.2.5), keeps it if it is one, and
    /// what the next picture's order counts start from.
    fn decoded(&mut self, pending: Pending, surface: sys::VASurfaceID) -> bool {
        let (sps, first) = (&pending.sps, &pending.slices[0].0);
        let max_frame_num = 1i64 << sps.log2_max_frame_num;
        let current = i64::from(first.frame_num);
        let pic_num = |reference: &Reference| {
            let frame_num = i64::from(reference.frame_num);
            if frame_num > current {
                frame_num - max_frame_num
            } else {
                frame_num
            }
        };
        let short = |reference: &Reference, number: i64| {
            reference.long_term.is_none() && pic_num(reference) == number
        };
        let (mut poc, mut frame_num, mut reset) = (pending.poc, first.frame_num, false);
        if first.nal_ref_idc != 0 {
            let mut long_term = None;
            if first.idr {
                self.references.clear();
                if first.long_term_reference {
                    long_term = Some(0);
                    self.max_long_term = 1;
                } else {
                    self.max_long_term = 0;
                }
            } else if let Some(mmcos) = &first.mmcos {
                for &mmco in mmcos {
                    match mmco {
                        Mmco::ForgetShort(difference) => {
                            let number = current - i64::from(difference) - 1;
                            self.references.retain(|r| !short(r, number));
                        }
                        Mmco::ForgetLong(number) => {
                            self.references.retain(|r| r.long_term != Some(number));
                        }
                        Mmco::ShortToLong(difference, index) => {
                            let number = current - i64::from(difference) - 1;
                            if self.references.iter().any(|r| short(r, number)) {
                                self.references.retain(|r| r.long_term != Some(index));
                                for reference in &mut self.references {
                                    if short(reference, number) {
                                        reference.long_term = Some(index);
                                    }
                                }
                            }
                        }
                        Mmco::MaxLong(plus1) => {
                            self.max_long_term = plus1;
                            self.references
                                .retain(|r| r.long_term.is_none_or(|index| index < plus1));
                        }
                        Mmco::ForgetAll => {
                            self.references.clear();
                            self.max_long_term = 0;
                            reset = true;
                        }
                        Mmco::CurrentToLong(index) => {
                            self.references.retain(|r| r.long_term != Some(index));
                            long_term = Some(index);
                        }
                    }
                }
            }
            // The sliding window (8.2.5.3), which also makes room in a stream that marked too few pictures unused.
            let room = sps.max_num_ref_frames.max(1) as usize;
            while self.references.len() >= room {
                let oldest = self
                    .references
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.long_term.is_none())
                    .min_by_key(|(_, r)| pic_num(r))
                    .map(|(index, _)| index);
                self.references.remove(oldest.unwrap_or(0));
            }
            if reset {
                // 8.2.1: after memory_management_control_operation 5 the picture counts from 0.
                let least = poc.0.min(poc.1);
                poc = (poc.0 - least, poc.1 - least);
                frame_num = 0;
            }
            self.references.push(Reference {
                surface,
                frame_num,
                poc,
                long_term,
            });
            self.previous.ref_frame_num = frame_num;
            if reset {
                (self.previous.poc_msb, self.previous.poc_lsb) = (0, poc.0);
            } else {
                (self.previous.poc_msb, self.previous.poc_lsb) =
                    (pending.poc_msb, i64::from(first.poc_lsb));
            }
        }
        self.previous.frame_num = frame_num;
        self.previous.frame_num_offset = if reset { 0 } else { pending.frame_num_offset };
        self.started = true;
        true
    }
}

/// The picture's TopFieldOrderCnt and BottomFieldOrderCnt (8.2.1), with PicOrderCntMsb and FrameNumOffset.
fn order(sps: &Sps, slice: &Slice, previous: &Previous) -> ((i64, i64), i64, i64) {
    let reference = slice.nal_ref_idc != 0;
    if sps.poc_type == 0 {
        let (prev_msb, prev_lsb) = if slice.idr {
            (0, 0)
        } else {
            (previous.poc_msb, previous.poc_lsb)
        };
        let max = 1i64 << sps.log2_max_poc_lsb;
        let lsb = i64::from(slice.poc_lsb);
        let msb = if lsb < prev_lsb && prev_lsb - lsb >= max / 2 {
            prev_msb + max
        } else if lsb > prev_lsb && lsb - prev_lsb > max / 2 {
            prev_msb - max
        } else {
            prev_msb
        };
        let top = msb + lsb;
        return ((top, top + i64::from(slice.delta_poc_bottom)), msb, 0);
    }
    let frame_num = i64::from(slice.frame_num);
    let offset = if slice.idr {
        0
    } else if previous.frame_num > slice.frame_num {
        previous.frame_num_offset + (1i64 << sps.log2_max_frame_num)
    } else {
        previous.frame_num_offset
    };
    if sps.poc_type == 2 {
        let poc = if slice.idr {
            0
        } else if reference {
            2 * (offset + frame_num)
        } else {
            2 * (offset + frame_num) - 1
        };
        return ((poc, poc), 0, offset);
    }
    let cycle = &sps.offset_for_ref_frame;
    let mut absolute = if cycle.is_empty() {
        0
    } else {
        offset + frame_num
    };
    if !reference && absolute > 0 {
        absolute -= 1;
    }
    let mut expected = 0;
    if absolute > 0 {
        let length = cycle.len() as i64;
        let per_cycle: i64 = cycle.iter().map(|&delta| i64::from(delta)).sum();
        expected = (absolute - 1) / length * per_cycle;
        for &delta in &cycle[..=((absolute - 1) % length) as usize] {
            expected += i64::from(delta);
        }
    }
    if !reference {
        expected += i64::from(sps.offset_for_non_ref_pic);
    }
    let top = expected + i64::from(slice.delta_poc[0]);
    let bottom =
        top + i64::from(sps.offset_for_top_to_bottom_field) + i64::from(slice.delta_poc[1]);
    ((top, bottom), 0, offset)
}

/// RefPicList0 of a P slice (8.2.4): the short-term pictures from the highest PicNum down, then the long-term ones from
/// the lowest LongTermPicNum up, changed as the slice says; `num_ref_idx_l0` entries (None where there is no picture).
pub(crate) fn list0(
    references: &[Reference],
    sps: &Sps,
    slice: &Slice,
) -> Result<Vec<Option<Reference>>> {
    let max_frame_num = 1i64 << sps.log2_max_frame_num;
    let current = i64::from(slice.frame_num);
    let pic_num = |reference: &Reference| {
        let frame_num = i64::from(reference.frame_num);
        if frame_num > current {
            frame_num - max_frame_num
        } else {
            frame_num
        }
    };
    let mut short: Vec<&Reference> = references
        .iter()
        .filter(|r| r.long_term.is_none())
        .collect();
    short.sort_by_key(|r| std::cmp::Reverse(pic_num(r)));
    let mut long: Vec<&Reference> = references
        .iter()
        .filter(|r| r.long_term.is_some())
        .collect();
    long.sort_by_key(|r| r.long_term);
    let count = slice.num_ref_idx_l0 as usize;
    let mut list: Vec<Option<Reference>> =
        short.into_iter().chain(long).map(|r| Some(*r)).collect();
    list.resize(count + 1, None);
    // 8.2.4.3: each modification puts a picture at the next place and takes it out further on.
    let (mut predicted, mut place) = (current, 0);
    for &(idc, number) in &slice.modifications {
        let picture = if idc == 2 {
            references
                .iter()
                .find(|r| r.long_term == Some(number))
                .ok_or_else(|| format!("H.264 long-term picture {number} is not a reference"))?
        } else {
            let difference = i64::from(number) + 1;
            let mut no_wrap = if idc == 0 {
                predicted - difference
            } else {
                predicted + difference
            };
            if no_wrap < 0 {
                no_wrap += max_frame_num;
            } else if no_wrap >= max_frame_num {
                no_wrap -= max_frame_num;
            }
            predicted = no_wrap;
            let wanted = if no_wrap > current {
                no_wrap - max_frame_num
            } else {
                no_wrap
            };
            references
                .iter()
                .find(|r| r.long_term.is_none() && pic_num(r) == wanted)
                .ok_or_else(|| format!("H.264 picture {wanted} is not a reference"))?
        };
        let picture = *picture;
        list.insert(place, Some(picture));
        list.pop();
        place += 1;
        let mut rest: Vec<Option<Reference>> = list
            .drain(place..)
            .filter(|entry| *entry != Some(picture))
            .collect();
        rest.resize(count + 1 - place, None);
        list.append(&mut rest);
    }
    list.truncate(count);
    Ok(list)
}

/// A slice's parameters for VA-API, with its list 0.
fn slice_parameters(
    slice: &Slice,
    size: usize,
    list: &[Option<Reference>],
) -> sys::VASliceParameterBufferH264 {
    let mut parameters: sys::VASliceParameterBufferH264 = unsafe { zeroed() };
    parameters.slice_data_size = size as u32;
    parameters.slice_data_flag = sys::VA_SLICE_DATA_FLAG_ALL;
    parameters.slice_data_bit_offset = slice.header_bits as u16;
    parameters.first_mb_in_slice = slice.first_mb as u16;
    parameters.slice_type = slice.slice_type as u8;
    parameters.num_ref_idx_l0_active_minus1 = slice.num_ref_idx_l0.saturating_sub(1) as u8;
    parameters.cabac_init_idc = slice.cabac_init_idc as u8;
    parameters.slice_qp_delta = slice.qp_delta as i8;
    parameters.disable_deblocking_filter_idc = slice.disable_deblocking_filter_idc as u8;
    parameters.slice_alpha_c0_offset_div2 = slice.alpha_c0_offset_div2 as i8;
    parameters.slice_beta_offset_div2 = slice.beta_offset_div2 as i8;
    parameters.RefPicList0 = [none(); 32];
    parameters.RefPicList1 = [none(); 32];
    for (slot, entry) in parameters.RefPicList0.iter_mut().zip(list) {
        *slot = entry.as_ref().map_or(none(), va_picture);
    }
    if let Some(weights) = &slice.weights {
        // VA-API takes every entry's weights, the ones the slice leaves out at their defaults (7.4.3.2).
        parameters.luma_log2_weight_denom = weights.luma_log2_denom as u8;
        parameters.chroma_log2_weight_denom = weights.chroma_log2_denom as u8;
        parameters.luma_weight_l0_flag = weights.luma.iter().any(Option::is_some).into();
        parameters.chroma_weight_l0_flag = weights.chroma.iter().any(Option::is_some).into();
        let (luma_default, chroma_default) = (
            1i32 << weights.luma_log2_denom,
            1i32 << weights.chroma_log2_denom,
        );
        for (index, luma) in weights.luma.iter().enumerate().take(32) {
            let (weight, offset) = luma.unwrap_or((luma_default, 0));
            parameters.luma_weight_l0[index] = weight as i16;
            parameters.luma_offset_l0[index] = offset as i16;
        }
        for (index, chroma) in weights.chroma.iter().enumerate().take(32) {
            let pairs = chroma.unwrap_or([(chroma_default, 0); 2]);
            for (plane, (weight, offset)) in pairs.into_iter().enumerate() {
                parameters.chroma_weight_l0[index][plane] = weight as i16;
                parameters.chroma_offset_l0[index][plane] = offset as i16;
            }
        }
    }
    parameters
}

/// A reference picture as VA-API takes it.
fn va_picture(reference: &Reference) -> sys::VAPictureH264 {
    let mut picture: sys::VAPictureH264 = unsafe { zeroed() };
    picture.picture_id = reference.surface;
    (picture.frame_idx, picture.flags) = match reference.long_term {
        Some(index) => (index, sys::VA_PICTURE_H264_LONG_TERM_REFERENCE),
        None => (
            reference.frame_num,
            sys::VA_PICTURE_H264_SHORT_TERM_REFERENCE,
        ),
    };
    picture.TopFieldOrderCnt = reference.poc.0 as i32;
    picture.BottomFieldOrderCnt = reference.poc.1 as i32;
    picture
}

fn none() -> sys::VAPictureH264 {
    let mut picture: sys::VAPictureH264 = unsafe { zeroed() };
    picture.picture_id = sys::VA_INVALID_SURFACE;
    picture.flags = sys::VA_PICTURE_H264_INVALID;
    picture
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::va_bits::{BitWriter, H264Profile, H264Stream, nal};

    /// An access unit of `stream`: its parameter sets before an IDR picture, then a slice header and a byte of data;
    /// with the header's bits after the start code.
    fn unit(stream: &H264Stream, idr: bool, frame_num: u32) -> (Vec<u8>, usize) {
        let mut data = Vec::new();
        if idr {
            data.extend(stream.sps().0);
            data.extend(stream.pps().0);
        }
        let (slice, bits) = stream.slice_header(idr, frame_num, 0);
        data.extend(slice);
        data.push(0x80);
        (data, bits as usize - 32)
    }

    /// The encoder's streams (one reference, order count type 2, frame_num of 8 bits) read through 300 pictures:
    /// the wraps of frame_num, each P picture referring to the one before, one reference kept.
    #[test]
    fn our_encoders_streams_read_with_one_reference() {
        for profile in [
            H264Profile::ConstrainedBaseline,
            H264Profile::Main,
            H264Profile::High,
        ] {
            let stream = H264Stream::new(profile, (1920, 1080), 60, 10_000_000);
            let mut h264 = H264::new();
            assert!(h264.read(&unit(&stream, false, 3).0).unwrap().is_none());
            for count in 0..300u32 {
                let idr = count == 0;
                let (data, bits) = unit(&stream, idr, count % 256);
                let pending = h264.read(&data).unwrap().unwrap();
                let slice = &pending.slices[0].0;
                assert_eq!(slice.header_bits, bits, "{profile:?} {count}");
                assert_eq!(pending.poc, (2 * i64::from(count), 2 * i64::from(count)));
                let shape = h264.shape(&pending).unwrap();
                assert_eq!(
                    (shape.coded, shape.visible, shape.references, shape.keyframe),
                    ((1920, 1088), (0, 0, 1920, 1080), 1, idr)
                );
                if !idr {
                    let list = list0(&h264.references, &pending.sps, slice).unwrap();
                    assert_eq!(list.len(), 1);
                    assert_eq!(list[0].map(|r| r.surface), Some((count - 1) % 3));
                }
                assert_eq!(h264.buffers(&pending, count % 3).unwrap().len(), 4);
                assert!(h264.decoded(pending, count % 3));
                assert_eq!(h264.held(), vec![count % 3]);
            }
            // A picture missing: frame_num jumps.
            let (data, _) = unit(&stream, false, 46);
            assert!(matches!(h264.read(&data), Err(error) if error.contains("missing")));
        }
    }

    /// A P slice header with everything a P slice may carry: a list change, weights, marking operations, CABAC and
    /// deblocking offsets.
    #[test]
    fn a_full_p_slice_header_reads() {
        let stream = H264Stream::new(H264Profile::High, (640, 360), 30, 2_000_000);
        let (sps_id, sps) = Sps::parse(&stream.sps().0[5..]).unwrap();
        assert_eq!((sps_id, sps.poc_type, sps.log2_max_frame_num), (0, 2, 8));
        let mut w = BitWriter::new();
        w.ue(0); // pic_parameter_set_id
        w.ue(0); // seq_parameter_set_id
        w.bit(true); // entropy_coding_mode_flag
        w.bit(false); // bottom_field_pic_order_in_frame_present_flag
        w.ue(0); // num_slice_groups_minus1
        w.ue(0);
        w.ue(0); // num_ref_idx_l0/l1_default_active_minus1
        w.bit(true); // weighted_pred_flag
        w.u(2, 0); // weighted_bipred_idc
        w.se(0);
        w.se(0);
        w.se(-2); // pic_init_qp, pic_init_qs, chroma_qp_index_offset
        w.bit(true); // deblocking_filter_control_present_flag
        w.bit(false);
        w.bit(false); // constrained_intra_pred_flag, redundant_pic_cnt_present_flag
        w.bit(true); // transform_8x8_mode_flag
        w.bit(false); // pic_scaling_matrix_present_flag
        w.se(3); // second_chroma_qp_index_offset
        w.trailing();
        let (pps_id, pps) = Pps::parse(&nal(&[0x68], &w).0[5..]).unwrap();
        assert_eq!(pps_id, 0);
        assert!(pps.weighted_pred && pps.transform_8x8_mode && pps.entropy_coding_mode);
        assert_eq!(
            (
                pps.chroma_qp_index_offset,
                pps.second_chroma_qp_index_offset
            ),
            (-2, 3)
        );
        let mut w = BitWriter::new();
        w.ue(0); // first_mb_in_slice
        w.ue(5); // slice_type: P (all slices)
        w.ue(0); // pic_parameter_set_id
        w.u(8, 3); // frame_num
        w.bit(true); // num_ref_idx_active_override_flag
        w.ue(1); // two entries
        w.bit(true); // ref_pic_list_modification_flag_l0
        w.ue(0);
        w.ue(0); // the picture before: abs_diff_pic_num_minus1 0
        w.ue(3);
        w.ue(5);
        w.ue(4); // luma_log2_weight_denom, chroma_log2_weight_denom
        w.bit(true);
        w.se(40);
        w.se(-3); // entry 0: luma
        w.bit(false); // entry 0: no chroma
        w.bit(false); // entry 1: no luma
        w.bit(true);
        for value in [16, 2, 15, -1] {
            w.se(value); // entry 1: chroma Cb, Cr
        }
        w.bit(true); // adaptive_ref_pic_marking_mode_flag
        w.ue(1);
        w.ue(0); // forget the picture before
        w.ue(4);
        w.ue(2); // max_long_term_frame_idx_plus1
        w.ue(6);
        w.ue(1); // this picture long-term at 1
        w.ue(0);
        w.ue(1); // cabac_init_idc
        w.se(-2); // slice_qp_delta
        w.ue(0);
        w.se(1);
        w.se(-1); // deblocking: on, alpha, beta
        let bits = w.bit_len();
        w.u(7, 0x55); // slice data
        let mut sets = (vec![None; 32], vec![None; 256]);
        sets.0[0] = Some(sps);
        sets.1[0] = Some(pps);
        let slice = Slice::parse(&nal(&[0x41], &w).0[4..], &sets.0, &sets.1).unwrap();
        assert_eq!(slice.header_bits, 8 + bits);
        assert_eq!(
            (slice.slice_type, slice.frame_num, slice.num_ref_idx_l0),
            (0, 3, 2)
        );
        assert_eq!(slice.modifications, vec![(0, 0)]);
        let weights = slice.weights.as_ref().unwrap();
        assert_eq!((weights.luma_log2_denom, weights.chroma_log2_denom), (5, 4));
        assert_eq!(weights.luma, vec![Some((40, -3)), None]);
        assert_eq!(weights.chroma, vec![None, Some([(16, 2), (15, -1)])]);
        assert_eq!(
            slice.mmcos,
            Some(vec![
                Mmco::ForgetShort(0),
                Mmco::MaxLong(2),
                Mmco::CurrentToLong(1)
            ])
        );
        assert_eq!((slice.cabac_init_idc, slice.qp_delta), (1, -2));
        assert_eq!(
            (slice.alpha_c0_offset_div2, slice.beta_offset_div2),
            (1, -1)
        );
        // VA-API takes every entry's weights, the defaults where the slice gives none.
        let parameters = slice_parameters(&slice, 100, &[]);
        assert_eq!(
            (
                parameters.luma_weight_l0_flag,
                parameters.chroma_weight_l0_flag
            ),
            (1, 1)
        );
        assert_eq!(&parameters.luma_weight_l0[..2], &[40, 32]);
        assert_eq!(&parameters.luma_offset_l0[..2], &[-3, 0]);
        assert_eq!(parameters.chroma_weight_l0[0], [16, 16]);
        assert_eq!(parameters.chroma_weight_l0[1], [16, 15]);
        assert_eq!(parameters.chroma_offset_l0[1], [2, -1]);
        assert_eq!(parameters.slice_data_bit_offset as usize, 8 + bits);
    }

    fn test_sps(max_num_ref_frames: u32) -> Sps {
        Sps {
            profile_idc: 100,
            level_idc: 40,
            log2_max_frame_num: 4,
            poc_type: 2,
            log2_max_poc_lsb: 0,
            delta_pic_order_always_zero: false,
            offset_for_non_ref_pic: 0,
            offset_for_top_to_bottom_field: 0,
            offset_for_ref_frame: Vec::new(),
            max_num_ref_frames,
            gaps_allowed: false,
            width_mbs: 1,
            height_mbs: 1,
            direct_8x8_inference: true,
            visible: (0, 0, 16, 16),
        }
    }

    fn test_pps() -> Pps {
        let mut w = BitWriter::new();
        for value in [0, 0] {
            w.ue(value); // pic_parameter_set_id, seq_parameter_set_id
        }
        w.u(2, 0); // entropy_coding_mode_flag, bottom_field_pic_order_in_frame_present_flag
        for value in [0, 0, 0] {
            w.ue(value); // num_slice_groups_minus1, num_ref_idx_l0/l1_default_active_minus1
        }
        w.u(3, 0); // weighted_pred_flag, weighted_bipred_idc
        for value in [0, 0, 0] {
            w.se(value); // pic_init_qp_minus26, pic_init_qs_minus26, chroma_qp_index_offset
        }
        w.u(3, 0); // deblocking, constrained intra, redundant_pic_cnt_present
        w.trailing();
        Pps::parse(w.bytes()).unwrap().1
    }

    fn p_slice(frame_num: u32, num_ref_idx_l0: u32) -> Slice {
        Slice {
            nal_ref_idc: 2,
            idr: false,
            first_mb: 0,
            slice_type: 0,
            pps_id: 0,
            frame_num,
            idr_pic_id: 0,
            poc_lsb: 0,
            delta_poc_bottom: 0,
            delta_poc: [0; 2],
            redundant_pic_cnt: 0,
            num_ref_idx_l0,
            modifications: Vec::new(),
            weights: None,
            long_term_reference: false,
            mmcos: None,
            cabac_init_idc: 0,
            qp_delta: 0,
            disable_deblocking_filter_idc: 0,
            alpha_c0_offset_div2: 0,
            beta_offset_div2: 0,
            header_bits: 0,
        }
    }

    fn short(frame_num: u32) -> Reference {
        Reference {
            surface: frame_num,
            frame_num,
            poc: (0, 0),
            long_term: None,
        }
    }

    fn long(surface: u32, index: u32) -> Reference {
        Reference {
            surface,
            frame_num: 0,
            poc: (0, 0),
            long_term: Some(index),
        }
    }

    /// List 0: short-term pictures nearest first (across frame_num's wrap), long-term ones after by their index; then
    /// moved as the slice says.
    #[test]
    fn list0_starts_nearest_first_and_moves_as_told() {
        let sps = test_sps(5);
        let references = [long(20, 2), short(13), short(15), long(21, 0), short(14)];
        let surfaces = |list: Vec<Option<Reference>>| -> Vec<Option<u32>> {
            list.iter().map(|entry| entry.map(|r| r.surface)).collect()
        };
        let mut slice = p_slice(1, 6);
        assert_eq!(
            surfaces(list0(&references, &sps, &slice).unwrap()),
            [Some(15), Some(14), Some(13), Some(21), Some(20), None]
        );
        // Picture 14 (three back from 1, past the wrap) first, then long-term 2.
        slice.num_ref_idx_l0 = 5;
        slice.modifications = vec![(0, 2), (2, 2)];
        assert_eq!(
            surfaces(list0(&references, &sps, &slice).unwrap()),
            [Some(14), Some(20), Some(15), Some(13), Some(21)]
        );
        slice.modifications = vec![(0, 9)];
        assert!(list0(&references, &sps, &slice).is_err());
    }

    fn pending(sps: &Sps, slice: Slice) -> Pending<'static> {
        Pending {
            sps: sps.clone(),
            pps: test_pps(),
            slices: vec![(slice, &[][..])],
            poc: (0, 0),
            poc_msb: 0,
            frame_num_offset: 0,
        }
    }

    /// The sliding window keeps the newest pictures; the marking operations forget, make long-term and limit.
    #[test]
    fn marking_follows_the_window_and_the_operations() {
        let sps = test_sps(2);
        let mut h264 = H264::new();
        let mut idr = p_slice(0, 0);
        (idr.idr, idr.slice_type) = (true, 2);
        h264.decoded(pending(&sps, idr), 0);
        for frame_num in 1..4 {
            h264.decoded(pending(&sps, p_slice(frame_num, 1)), frame_num);
        }
        assert_eq!(h264.held(), vec![2, 3]);
        let sps = test_sps(4);
        h264.references = vec![short(5), short(6), short(7)];
        let mut slice = p_slice(8, 1);
        slice.mmcos = Some(vec![
            Mmco::ForgetShort(1),
            Mmco::ShortToLong(0, 3),
            Mmco::CurrentToLong(1),
        ]);
        h264.max_long_term = 4;
        h264.decoded(pending(&sps, slice), 8);
        assert_eq!(
            h264.references,
            [short(5), long(7, 3), long(8, 1)].map(|mut r| {
                r.frame_num = r.surface;
                r
            })
        );
        let mut slice = p_slice(9, 1);
        slice.mmcos = Some(vec![Mmco::MaxLong(2)]);
        h264.decoded(pending(&sps, slice), 9);
        assert_eq!(h264.held(), vec![5, 8, 9]);
        let mut slice = p_slice(10, 1);
        slice.mmcos = Some(vec![Mmco::ForgetAll]);
        h264.decoded(pending(&sps, slice), 10);
        assert_eq!(
            h264.references,
            vec![Reference {
                surface: 10,
                frame_num: 0,
                poc: (0, 0),
                long_term: None
            }]
        );
    }

    /// Order count type 0 carries its high part across the low part's wrap, both ways; type 1 follows its cycle.
    #[test]
    fn order_counts_follow_their_types() {
        let mut sps = test_sps(1);
        (sps.poc_type, sps.log2_max_poc_lsb) = (0, 4);
        let mut slice = p_slice(1, 1);
        let previous = Previous {
            poc_msb: 32,
            poc_lsb: 14,
            ..Previous::default()
        };
        slice.poc_lsb = 2;
        assert_eq!(order(&sps, &slice, &previous), ((50, 50), 48, 0));
        let previous = Previous {
            poc_msb: 32,
            poc_lsb: 2,
            ..Previous::default()
        };
        slice.poc_lsb = 14;
        slice.delta_poc_bottom = 1;
        assert_eq!(order(&sps, &slice, &previous), ((30, 31), 16, 0));
        // Type 1: a cycle of two reference pictures, 4 and 2 apart; a non-reference picture 1 earlier.
        (
            sps.poc_type,
            sps.offset_for_ref_frame,
            sps.offset_for_non_ref_pic,
        ) = (1, vec![4, 2], -1);
        let mut slice = p_slice(3, 1);
        slice.delta_poc = [0, 0];
        let previous = Previous {
            frame_num: 2,
            ..Previous::default()
        };
        assert_eq!(order(&sps, &slice, &previous).0, (10, 10));
        slice.nal_ref_idc = 0;
        assert_eq!(order(&sps, &slice, &previous).0, (5, 5));
    }
}
