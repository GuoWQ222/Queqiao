//! The headers the VA-API encoder writes itself (va_encode.rs): H.264's SPS, PPS and slice header, H.265's VPS, SPS,
//! PPS and slice segment header, as the driver is given them ("packed headers"). Written here rather than left to the
//! driver so every GPU's stream says the same: BT.709 limited range (what the converter makes), timing, no picture
//! reordering (a decoder shows each picture at once), and the parameter sets again with every keyframe.
//!
//! The stream they describe is the low-latency one of every Queqiao encoder: one slice per picture, each picture
//! predicted from the one before only (no B-frames), an IDR picture when asked for. H.264 counts pictures with
//! `pic_order_cnt_type` 2 (order = decoding order, nothing in the slice header); H.265 with a short POC.
//!
//! Pure: no VA-API here, tested on every Linux build.

/// Writes bits most significant first, as the standards' syntax does.
#[derive(Default)]
pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    /// Bits written so far.
    bits: usize,
}

impl BitWriter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// `count` bits (at most 32) of `value`, most significant first.
    pub(crate) fn u(&mut self, count: u32, value: u32) {
        debug_assert!(count <= 32 && (count == 32 || value >> count == 0));
        for bit in (0..count).rev() {
            self.bit(value >> bit & 1 != 0);
        }
    }

    pub(crate) fn bit(&mut self, set: bool) {
        if self.bits.is_multiple_of(8) {
            self.bytes.push(0);
        }
        if set {
            let last = self.bytes.len() - 1;
            self.bytes[last] |= 0x80 >> (self.bits % 8);
        }
        self.bits += 1;
    }

    /// ue(v): unsigned Exp-Golomb.
    pub(crate) fn ue(&mut self, value: u32) {
        let coded = u64::from(value) + 1;
        let length = 64 - coded.leading_zeros();
        for _ in 1..length {
            self.bit(false);
        }
        for bit in (0..length).rev() {
            self.bit(coded >> bit & 1 != 0);
        }
    }

    /// se(v): signed Exp-Golomb (0, 1, -1, 2, -2, ...).
    pub(crate) fn se(&mut self, value: i32) {
        let mapped = if value > 0 {
            2 * value.unsigned_abs() - 1
        } else {
            2 * value.unsigned_abs()
        };
        self.ue(mapped);
    }

    /// rbsp_trailing_bits(): a one, then zeros to the byte's end.
    pub(crate) fn trailing(&mut self) {
        self.bit(true);
        while !self.bits.is_multiple_of(8) {
            self.bit(false);
        }
    }

    pub(crate) fn bit_len(&self) -> usize {
        self.bits
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// A NAL unit as the driver and the stream take it: a 4-byte start code, the NAL header, the payload with emulation
/// prevention bytes (0x03 after two zero bytes before a byte of 0 to 3). Returns the bytes and their length in bits: a
/// slice header ends mid-byte (the encoder's slice data follows it bit by bit), so only its whole bytes are escaped.
pub(crate) fn nal(header: &[u8], payload: &BitWriter) -> (Vec<u8>, u32) {
    let mut out = vec![0, 0, 0, 1];
    out.extend_from_slice(header);
    let whole = payload.bit_len() / 8;
    let mut zeros = 0;
    for &byte in &payload.bytes()[..whole] {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    let mut bits = out.len() * 8;
    if whole < payload.bytes().len() {
        out.push(payload.bytes()[whole]);
        bits += payload.bit_len() % 8;
    }
    (out, bits as u32)
}

/// The colour the converter makes (cpu_convert.rs): BT.709 primaries, transfer and matrix, limited range. Written into
/// both codecs' VUI: `video_format` 5 (unspecified), not full range, colour description 1, 1, 1.
fn bt709_signal(w: &mut BitWriter) {
    w.bit(true); // video_signal_type_present_flag
    w.u(3, 5); // video_format
    w.bit(false); // video_full_range_flag
    w.bit(true); // colour_description_present_flag
    w.u(8, 1); // colour_primaries
    w.u(8, 1); // transfer_characteristics
    w.u(8, 1); // matrix_coefficients
}

/// H.264 profiles the encoder may be opened with, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum H264Profile {
    High,
    Main,
    ConstrainedBaseline,
}

impl H264Profile {
    fn idc(self) -> u32 {
        match self {
            Self::High => 100,
            Self::Main => 77,
            Self::ConstrainedBaseline => 66,
        }
    }

    /// CABAC everywhere but Constrained Baseline (which has only CAVLC).
    pub(crate) fn cabac(self) -> bool {
        self != Self::ConstrainedBaseline
    }

    /// The bitrate factor of table A-1's MaxBR (cpbBrVclFactor): 1250 for High, 1000 below.
    fn bitrate_factor(self) -> u64 {
        if self == Self::High { 1250 } else { 1000 }
    }
}

/// log2 of H.264's MaxFrameNum: frame_num takes this many bits in each slice header and counts the pictures since the
/// last IDR picture, wrapping.
pub(crate) const H264_LOG2_MAX_FRAME_NUM: u32 = 8;

/// What an H.264 stream is: the SPS, PPS and slice headers come from this, as do the driver's parameters.
#[derive(Clone, Debug)]
pub(crate) struct H264Stream {
    pub(crate) profile: H264Profile,
    pub(crate) level_idc: u8,
    /// The coded size in macroblocks (16x16).
    pub(crate) width_mbs: u32,
    pub(crate) height_mbs: u32,
    /// Luma columns and rows cropped off the right and bottom (the coded size is whole macroblocks).
    pub(crate) crop_right: u32,
    pub(crate) crop_bottom: u32,
    pub(crate) fps: u32,
}

impl H264Stream {
    /// The stream for a picture of `width` x `height` at `fps`, peaking at `peak_bitrate` bits a second.
    pub(crate) fn new(
        profile: H264Profile,
        (width, height): (u32, u32),
        fps: u32,
        peak_bitrate: u32,
    ) -> Self {
        let width_mbs = width.div_ceil(16);
        let height_mbs = height.div_ceil(16);
        Self {
            profile,
            level_idc: h264_level(profile, width_mbs, height_mbs, fps, peak_bitrate),
            width_mbs,
            height_mbs,
            crop_right: width_mbs * 16 - width,
            crop_bottom: height_mbs * 16 - height,
            fps: fps.max(1),
        }
    }

    /// The time scale written into the VUI: two ticks a frame (H.264 counts fields).
    pub(crate) fn time_scale(&self) -> u32 {
        self.fps * 2
    }

    pub(crate) fn sps(&self) -> (Vec<u8>, u32) {
        let mut w = BitWriter::new();
        w.u(8, self.profile.idc());
        // constraint_set0..5: Constrained Baseline is Baseline (set0) that Main decoders take (set1); Main says set1.
        let (set0, set1) = match self.profile {
            H264Profile::ConstrainedBaseline => (true, true),
            H264Profile::Main => (false, true),
            H264Profile::High => (false, false),
        };
        w.bit(set0);
        w.bit(set1);
        w.u(6, 0); // constraint_set2..5, reserved_zero_2bits
        w.u(8, u32::from(self.level_idc));
        w.ue(0); // seq_parameter_set_id
        if self.profile == H264Profile::High {
            w.ue(1); // chroma_format_idc: 4:2:0
            w.ue(0); // bit_depth_luma_minus8
            w.ue(0); // bit_depth_chroma_minus8
            w.bit(false); // qpprime_y_zero_transform_bypass_flag
            w.bit(false); // seq_scaling_matrix_present_flag
        }
        w.ue(H264_LOG2_MAX_FRAME_NUM - 4);
        w.ue(2); // pic_order_cnt_type: order follows frame_num, nothing more in each slice header
        w.ue(1); // max_num_ref_frames
        w.bit(false); // gaps_in_frame_num_value_allowed_flag
        w.ue(self.width_mbs - 1);
        w.ue(self.height_mbs - 1); // pic_height_in_map_units_minus1 (frames only)
        w.bit(true); // frame_mbs_only_flag
        w.bit(true); // direct_8x8_inference_flag
        let cropped = self.crop_right != 0 || self.crop_bottom != 0;
        w.bit(cropped);
        if cropped {
            // In chroma samples: two luma samples each way for 4:2:0.
            w.ue(0);
            w.ue(self.crop_right / 2);
            w.ue(0);
            w.ue(self.crop_bottom / 2);
        }
        w.bit(true); // vui_parameters_present_flag
        w.bit(false); // aspect_ratio_info_present_flag
        w.bit(false); // overscan_info_present_flag
        bt709_signal(&mut w);
        w.bit(false); // chroma_loc_info_present_flag
        w.bit(true); // timing_info_present_flag
        w.u(32, 1); // num_units_in_tick
        w.u(32, self.time_scale());
        w.bit(false); // fixed_frame_rate_flag: a screen sends a picture when it changes
        w.bit(false); // nal_hrd_parameters_present_flag
        w.bit(false); // vcl_hrd_parameters_present_flag
        w.bit(false); // pic_struct_present_flag
        w.bit(true); // bitstream_restriction_flag
        w.bit(true); // motion_vectors_over_pic_boundaries_flag
        w.ue(0); // max_bytes_per_pic_denom
        w.ue(0); // max_bits_per_mb_denom
        w.ue(15); // log2_max_mv_length_horizontal
        w.ue(15); // log2_max_mv_length_vertical
        w.ue(0); // max_num_reorder_frames: each picture is shown as soon as it is decoded
        w.ue(1); // max_dec_frame_buffering
        w.trailing();
        nal(&[0x67], &w) // nal_ref_idc 3, type 7
    }

    pub(crate) fn pps(&self) -> (Vec<u8>, u32) {
        let mut w = BitWriter::new();
        w.ue(0); // pic_parameter_set_id
        w.ue(0); // seq_parameter_set_id
        w.bit(self.profile.cabac()); // entropy_coding_mode_flag
        w.bit(false); // bottom_field_pic_order_in_frame_present_flag
        w.ue(0); // num_slice_groups_minus1
        w.ue(0); // num_ref_idx_l0_default_active_minus1: one reference picture
        w.ue(0); // num_ref_idx_l1_default_active_minus1
        w.bit(false); // weighted_pred_flag
        w.u(2, 0); // weighted_bipred_idc
        w.se(0); // pic_init_qp_minus26
        w.se(0); // pic_init_qs_minus26
        w.se(0); // chroma_qp_index_offset
        w.bit(true); // deblocking_filter_control_present_flag
        w.bit(false); // constrained_intra_pred_flag
        w.bit(false); // redundant_pic_cnt_present_flag
        w.trailing();
        nal(&[0x68], &w) // nal_ref_idc 3, type 8
    }

    /// The slice header of a picture: an IDR picture (`idr_pic_id` 0 or 1, alternating) or a P picture predicted
    /// from the one before (`frame_num` counted since the IDR picture). Ends where the slice data starts.
    pub(crate) fn slice_header(
        &self,
        idr: bool,
        frame_num: u32,
        idr_pic_id: u32,
    ) -> (Vec<u8>, u32) {
        nal(
            &[h264_slice_nal_header(idr)],
            &self.slice_header_bits(idr, frame_num, idr_pic_id),
        )
    }

    /// The slice header's bits, before emulation prevention (the tests write slice data after them).
    fn slice_header_bits(&self, idr: bool, frame_num: u32, idr_pic_id: u32) -> BitWriter {
        let mut w = BitWriter::new();
        w.ue(0); // first_mb_in_slice
        w.ue(if idr { 7 } else { 5 }); // slice_type: I or P, every slice of the picture alike
        w.ue(0); // pic_parameter_set_id
        w.u(
            H264_LOG2_MAX_FRAME_NUM,
            frame_num % (1 << H264_LOG2_MAX_FRAME_NUM),
        );
        if idr {
            w.ue(idr_pic_id);
        } else {
            w.bit(false); // num_ref_idx_active_override_flag
            w.bit(false); // ref_pic_list_modification_flag_l0
        }
        // dec_ref_pic_marking(): every picture is a reference.
        if idr {
            w.bit(false); // no_output_of_prior_pics_flag
            w.bit(false); // long_term_reference_flag
        } else {
            w.bit(false); // adaptive_ref_pic_marking_mode_flag: sliding window
        }
        if self.profile.cabac() && !idr {
            w.ue(0); // cabac_init_idc
        }
        w.se(0); // slice_qp_delta
        w.ue(0); // disable_deblocking_filter_idc
        w.se(0); // slice_alpha_c0_offset_div2
        w.se(0); // slice_beta_offset_div2
        w
    }
}

/// The NAL header of a slice: nal_ref_idc 3 for IDR pictures, 2 for the others (all are references).
fn h264_slice_nal_header(idr: bool) -> u8 {
    if idr { 0x65 } else { 0x41 }
}

/// The lowest H.264 level (level_idc) for the picture and rate (table A-1: frame size, macroblock rate, bitrate); the
/// highest when nothing fits.
pub(crate) fn h264_level(
    profile: H264Profile,
    width_mbs: u32,
    height_mbs: u32,
    fps: u32,
    peak_bitrate: u32,
) -> u8 {
    // level_idc, MaxMBPS, MaxFS, MaxBR (in 1000 or 1250 bits a second).
    const LEVELS: [(u8, u64, u64, u64); 16] = [
        (10, 1_485, 99, 64),
        (11, 3_000, 396, 192),
        (12, 6_000, 396, 384),
        (13, 11_880, 396, 768),
        (20, 11_880, 396, 2_000),
        (21, 19_800, 792, 4_000),
        (22, 20_250, 1_620, 4_000),
        (30, 40_500, 1_620, 10_000),
        (31, 108_000, 3_600, 14_000),
        (32, 216_000, 5_120, 20_000),
        (40, 245_760, 8_192, 20_000),
        (41, 245_760, 8_192, 50_000),
        (42, 522_240, 8_704, 50_000),
        (50, 589_824, 22_080, 135_000),
        (51, 983_040, 36_864, 240_000),
        (52, 2_073_600, 36_864, 240_000),
    ];
    const HIGHER: [(u8, u64, u64, u64); 3] = [
        (60, 4_177_920, 139_264, 240_000),
        (61, 8_355_840, 139_264, 480_000),
        (62, 16_711_680, 139_264, 800_000),
    ];
    let frame = u64::from(width_mbs) * u64::from(height_mbs);
    let rate = frame * u64::from(fps.max(1));
    let side = u64::from(width_mbs.max(height_mbs));
    LEVELS
        .iter()
        .chain(HIGHER.iter())
        .find(|&&(_, max_rate, max_frame, max_bitrate)| {
            // Neither side longer than sqrt(8 * MaxFS) macroblocks.
            frame <= max_frame
                && side * side <= 8 * max_frame
                && rate <= max_rate
                && u64::from(peak_bitrate) <= max_bitrate * profile.bitrate_factor()
        })
        .map_or(62, |&(level, ..)| level)
}

/// The coding block sizes of an H.265 stream, as the driver allows them (log2 of the sizes in luma samples).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HevcBlocks {
    pub(crate) log2_min_cb: u32,
    /// log2 of the coding tree block (CTB).
    pub(crate) log2_ctb: u32,
    pub(crate) log2_min_tb: u32,
    pub(crate) log2_max_tb: u32,
    pub(crate) max_depth_inter: u32,
    pub(crate) max_depth_intra: u32,
}

impl Default for HevcBlocks {
    /// For a driver that does not say: CTBs of 32, coding blocks down to 8, transforms of 4 to 32 at any depth (what
    /// encoders took before drivers said their sizes).
    fn default() -> Self {
        Self {
            log2_min_cb: 3,
            log2_ctb: 5,
            log2_min_tb: 2,
            log2_max_tb: 5,
            max_depth_inter: 3,
            max_depth_intra: 3,
        }
    }
}

/// The coding tools of an H.265 stream that drivers differ in: each on where the driver has it (some where it must).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HevcTools {
    /// Asymmetric motion partitions.
    pub(crate) amp: bool,
    /// Sample adaptive offset (an in-loop filter).
    pub(crate) sao: bool,
    /// Motion vectors predicted from the reference picture's too.
    pub(crate) temporal_mvp: bool,
    /// Rate control changes the quantiser block by block (cu_qp_delta): everything but a fixed QP.
    pub(crate) cu_qp_delta: bool,
    pub(crate) sign_data_hiding: bool,
    pub(crate) transform_skip: bool,
    /// The driver codes P pictures as B pictures whose two lists hold the same picture ("generalized P/B": Intel's
    /// low-power H.265 encoder takes no P slices).
    pub(crate) p_as_b: bool,
}

/// log2 of H.265's MaxPicOrderCntLsb: the POC bits in each P slice header.
pub(crate) const HEVC_LOG2_MAX_POC_LSB: u32 = 8;

/// What an H.265 stream is: the VPS, SPS, PPS and slice headers come from this, as do the driver's parameters.
#[derive(Clone, Debug)]
pub(crate) struct HevcStream {
    pub(crate) ten_bit: bool,
    pub(crate) level_idc: u8,
    /// The coded size in luma samples: whole minimum coding blocks.
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) crop_right: u32,
    pub(crate) crop_bottom: u32,
    pub(crate) blocks: HevcBlocks,
    pub(crate) tools: HevcTools,
    pub(crate) fps: u32,
}

impl HevcStream {
    /// The stream for a picture of `width` x `height` coded as `coded_width` x `coded_height` (whole minimum coding
    /// blocks), at `fps`, peaking at `peak_bitrate` bits a second.
    pub(crate) fn new(
        ten_bit: bool,
        (width, height): (u32, u32),
        (coded_width, coded_height): (u32, u32),
        (blocks, tools): (HevcBlocks, HevcTools),
        fps: u32,
        peak_bitrate: u32,
    ) -> Self {
        Self {
            ten_bit,
            level_idc: hevc_level(coded_width, coded_height, fps, peak_bitrate),
            width: coded_width,
            height: coded_height,
            crop_right: coded_width - width,
            crop_bottom: coded_height - height,
            blocks,
            tools,
            fps: fps.max(1),
        }
    }

    /// Main (1) or Main 10 (2).
    pub(crate) fn profile_idc(&self) -> u32 {
        if self.ten_bit { 2 } else { 1 }
    }

    /// The coding tree blocks of a picture.
    pub(crate) fn ctbs(&self) -> u32 {
        let ctb = 1 << self.blocks.log2_ctb;
        self.width.div_ceil(ctb) * self.height.div_ceil(ctb)
    }

    /// profile_tier_level(1, 0): Main tier, progressive frames.
    fn profile_tier_level(&self, w: &mut BitWriter) {
        w.u(2, 0); // general_profile_space
        w.bit(false); // general_tier_flag: Main
        w.u(5, self.profile_idc());
        // general_profile_compatibility_flag[32]: a Main stream is also Main 10.
        for j in 0..32 {
            w.bit(j == self.profile_idc() || (j == 2 && !self.ten_bit));
        }
        w.bit(true); // general_progressive_source_flag
        w.bit(false); // general_interlaced_source_flag
        w.bit(false); // general_non_packed_constraint_flag
        w.bit(true); // general_frame_only_constraint_flag
        w.u(32, 0); // general_reserved_zero_43bits (32 + 11) and general_inbld_flag
        w.u(12, 0);
        w.u(8, u32::from(self.level_idc));
    }

    /// The VUI's timing: one tick a frame.
    fn timing(&self, w: &mut BitWriter) {
        w.u(32, 1); // num_units_in_tick
        w.u(32, self.fps); // time_scale
        w.bit(false); // poc_proportional_to_timing_flag
    }

    pub(crate) fn vps(&self) -> (Vec<u8>, u32) {
        let mut w = BitWriter::new();
        w.u(4, 0); // vps_video_parameter_set_id
        w.bit(true); // vps_base_layer_internal_flag
        w.bit(true); // vps_base_layer_available_flag
        w.u(6, 0); // vps_max_layers_minus1
        w.u(3, 0); // vps_max_sub_layers_minus1
        w.bit(true); // vps_temporal_id_nesting_flag
        w.u(16, 0xFFFF); // vps_reserved_0xffff_16bits
        self.profile_tier_level(&mut w);
        w.bit(false); // vps_sub_layer_ordering_info_present_flag
        w.ue(1); // vps_max_dec_pic_buffering_minus1: the picture and the one it is predicted from
        w.ue(0); // vps_max_num_reorder_pics
        w.ue(0); // vps_max_latency_increase_plus1
        w.u(6, 0); // vps_max_layer_id
        w.ue(0); // vps_num_layer_sets_minus1
        w.bit(true); // vps_timing_info_present_flag
        self.timing(&mut w);
        w.ue(0); // vps_num_hrd_parameters
        w.bit(false); // vps_extension_flag
        w.trailing();
        nal(&[32 << 1, 1], &w)
    }

    pub(crate) fn sps(&self) -> (Vec<u8>, u32) {
        let blocks = self.blocks;
        let mut w = BitWriter::new();
        w.u(4, 0); // sps_video_parameter_set_id
        w.u(3, 0); // sps_max_sub_layers_minus1
        w.bit(true); // sps_temporal_id_nesting_flag
        self.profile_tier_level(&mut w);
        w.ue(0); // sps_seq_parameter_set_id
        w.ue(1); // chroma_format_idc: 4:2:0
        w.ue(self.width); // pic_width_in_luma_samples
        w.ue(self.height); // pic_height_in_luma_samples
        let cropped = self.crop_right != 0 || self.crop_bottom != 0;
        w.bit(cropped); // conformance_window_flag
        if cropped {
            // In chroma samples (SubWidthC = SubHeightC = 2).
            w.ue(0);
            w.ue(self.crop_right / 2);
            w.ue(0);
            w.ue(self.crop_bottom / 2);
        }
        let depth = if self.ten_bit { 2 } else { 0 };
        w.ue(depth); // bit_depth_luma_minus8
        w.ue(depth); // bit_depth_chroma_minus8
        w.ue(HEVC_LOG2_MAX_POC_LSB - 4);
        w.bit(false); // sps_sub_layer_ordering_info_present_flag
        w.ue(1); // sps_max_dec_pic_buffering_minus1
        w.ue(0); // sps_max_num_reorder_pics
        w.ue(0); // sps_max_latency_increase_plus1
        w.ue(blocks.log2_min_cb - 3);
        w.ue(blocks.log2_ctb - blocks.log2_min_cb);
        w.ue(blocks.log2_min_tb - 2);
        w.ue(blocks.log2_max_tb - blocks.log2_min_tb);
        w.ue(blocks.max_depth_inter);
        w.ue(blocks.max_depth_intra);
        w.bit(false); // scaling_list_enabled_flag
        w.bit(self.tools.amp); // amp_enabled_flag
        w.bit(self.tools.sao); // sample_adaptive_offset_enabled_flag
        w.bit(false); // pcm_enabled_flag
        w.ue(0); // num_short_term_ref_pic_sets: each P slice header carries its own
        w.bit(false); // long_term_ref_pics_present_flag
        w.bit(self.tools.temporal_mvp); // sps_temporal_mvp_enabled_flag
        w.bit(false); // strong_intra_smoothing_enabled_flag
        w.bit(true); // vui_parameters_present_flag
        w.bit(false); // aspect_ratio_info_present_flag
        w.bit(false); // overscan_info_present_flag
        bt709_signal(&mut w);
        w.bit(false); // chroma_loc_info_present_flag
        w.bit(false); // neutral_chroma_indication_flag
        w.bit(false); // field_seq_flag
        w.bit(false); // frame_field_info_present_flag
        w.bit(false); // default_display_window_flag
        w.bit(true); // vui_timing_info_present_flag
        self.timing(&mut w);
        w.bit(false); // vui_hrd_parameters_present_flag
        w.bit(true); // bitstream_restriction_flag
        w.bit(false); // tiles_fixed_structure_flag
        w.bit(true); // motion_vectors_over_pic_boundaries_flag
        w.bit(true); // restricted_ref_pic_lists_flag
        w.ue(0); // min_spatial_segmentation_idc
        w.ue(0); // max_bytes_per_pic_denom
        w.ue(0); // max_bits_per_min_cu_denom
        w.ue(15); // log2_max_mv_length_horizontal
        w.ue(15); // log2_max_mv_length_vertical
        w.bit(false); // sps_extension_present_flag
        w.trailing();
        nal(&[33 << 1, 1], &w)
    }

    pub(crate) fn pps(&self) -> (Vec<u8>, u32) {
        let mut w = BitWriter::new();
        w.ue(0); // pps_pic_parameter_set_id
        w.ue(0); // pps_seq_parameter_set_id
        w.bit(false); // dependent_slice_segments_enabled_flag
        w.bit(false); // output_flag_present_flag
        w.u(3, 0); // num_extra_slice_header_bits
        w.bit(self.tools.sign_data_hiding); // sign_data_hiding_enabled_flag
        w.bit(false); // cabac_init_present_flag
        w.ue(0); // num_ref_idx_l0_default_active_minus1: one reference picture
        w.ue(0); // num_ref_idx_l1_default_active_minus1 (the same one, where P pictures go as B)
        w.se(0); // init_qp_minus26
        w.bit(false); // constrained_intra_pred_flag
        w.bit(self.tools.transform_skip); // transform_skip_enabled_flag
        w.bit(self.tools.cu_qp_delta); // cu_qp_delta_enabled_flag
        if self.tools.cu_qp_delta {
            w.ue(0); // diff_cu_qp_delta_depth
        }
        w.se(0); // pps_cb_qp_offset
        w.se(0); // pps_cr_qp_offset
        w.bit(false); // pps_slice_chroma_qp_offsets_present_flag
        w.bit(false); // weighted_pred_flag
        w.bit(false); // weighted_bipred_flag
        w.bit(false); // transquant_bypass_enabled_flag
        w.bit(false); // tiles_enabled_flag
        w.bit(false); // entropy_coding_sync_enabled_flag
        w.bit(true); // pps_loop_filter_across_slices_enabled_flag
        w.bit(false); // deblocking_filter_control_present_flag
        w.bit(false); // pps_scaling_list_data_present_flag
        w.bit(false); // lists_modification_present_flag
        w.ue(0); // log2_parallel_merge_level_minus2
        w.bit(false); // slice_segment_header_extension_present_flag
        w.bit(false); // pps_extension_present_flag
        w.trailing();
        nal(&[34 << 1, 1], &w)
    }

    /// The slice segment header of a picture: IDR (IDR_W_RADL) or predicted from the one before (TRAIL_R, POC
    /// `poc` counted since the IDR picture). Ends byte-aligned, where the slice data starts.
    pub(crate) fn slice_header(&self, idr: bool, poc: u32) -> (Vec<u8>, u32) {
        let mut w = BitWriter::new();
        w.bit(true); // first_slice_segment_in_pic_flag
        if idr {
            w.bit(false); // no_output_of_prior_pics_flag
        }
        w.ue(0); // slice_pic_parameter_set_id
        let tools = self.tools;
        let slice_type = match (idr, tools.p_as_b) {
            (true, _) => 2,
            (false, false) => 1,
            (false, true) => 0,
        };
        w.ue(slice_type);
        if !idr {
            w.u(HEVC_LOG2_MAX_POC_LSB, poc % (1 << HEVC_LOG2_MAX_POC_LSB));
            w.bit(false); // short_term_ref_pic_set_sps_flag
            // st_ref_pic_set(0): the picture before, used.
            w.ue(1); // num_negative_pics
            w.ue(0); // num_positive_pics
            w.ue(0); // delta_poc_s0_minus1
            w.bit(true); // used_by_curr_pic_s0_flag
            if tools.temporal_mvp {
                w.bit(true); // slice_temporal_mvp_enabled_flag
            }
        }
        if tools.sao {
            w.bit(true); // slice_sao_luma_flag
            w.bit(true); // slice_sao_chroma_flag
        }
        if !idr {
            w.bit(false); // num_ref_idx_active_override_flag
            if tools.p_as_b {
                w.bit(false); // mvd_l1_zero_flag
            }
            if tools.temporal_mvp && tools.p_as_b {
                w.bit(true); // collocated_from_l0_flag (one reference: no collocated_ref_idx)
            }
            w.ue(0); // five_minus_max_num_merge_cand
        }
        w.se(0); // slice_qp_delta
        // pps_loop_filter_across_slices_enabled_flag, and the deblocking filter on.
        w.bit(true); // slice_loop_filter_across_slices_enabled_flag
        // byte_alignment(): a one, then zeros.
        w.trailing();
        let nal_type = if idr { 19 } else { 1 };
        nal(&[nal_type << 1, 1], &w)
    }
}

/// The lowest H.265 Main-tier level (general_level_idc: 30 x the level) for the picture and rate (table A.8: picture
/// size, luma sample rate, bitrate); the highest when nothing fits.
pub(crate) fn hevc_level(width: u32, height: u32, fps: u32, peak_bitrate: u32) -> u8 {
    // general_level_idc, MaxLumaPs, MaxLumaSr, MaxBR (Main tier, 1000 bits a second for Main and Main 10).
    const LEVELS: [(u8, u64, u64, u64); 13] = [
        (30, 36_864, 552_960, 128),
        (60, 122_880, 3_686_400, 1_500),
        (63, 245_760, 7_372_800, 3_000),
        (90, 552_960, 16_588_800, 6_000),
        (93, 983_040, 33_177_600, 10_000),
        (120, 2_228_224, 66_846_720, 12_000),
        (123, 2_228_224, 133_693_440, 20_000),
        (150, 8_912_896, 267_386_880, 25_000),
        (153, 8_912_896, 534_773_760, 40_000),
        (156, 8_912_896, 1_069_547_520, 60_000),
        (180, 35_651_584, 1_069_547_520, 60_000),
        (183, 35_651_584, 2_139_095_040, 120_000),
        (186, 35_651_584, 4_278_190_080, 240_000),
    ];
    let picture = u64::from(width) * u64::from(height);
    let rate = picture * u64::from(fps.max(1));
    let side = u64::from(width.max(height));
    LEVELS
        .iter()
        .find(|&&(_, max_picture, max_rate, max_bitrate)| {
            // Neither side longer than sqrt(8 * MaxLumaPs).
            picture <= max_picture
                && side * side <= 8 * max_picture
                && rate <= max_rate
                && u64::from(peak_bitrate) <= max_bitrate * 1000
        })
        .map_or(186, |&(level, ..)| level)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads bits back, as a decoder would (after removing emulation prevention).
    struct Reader<'a> {
        bytes: &'a [u8],
        at: usize,
    }

    impl Reader<'_> {
        fn u(&mut self, count: u32) -> u32 {
            (0..count).fold(0, |value, _| {
                let bit = self.bytes[self.at / 8] >> (7 - self.at % 8) & 1;
                self.at += 1;
                value << 1 | u32::from(bit)
            })
        }

        fn ue(&mut self) -> u32 {
            let mut zeros = 0;
            while self.u(1) == 0 {
                zeros += 1;
            }
            (1 << zeros) - 1 + self.u(zeros)
        }

        fn se(&mut self) -> i32 {
            let value = self.ue() as i32;
            if value % 2 == 1 {
                (value + 1) / 2
            } else {
                -value / 2
            }
        }
    }

    /// A NAL unit's payload without its start code, header and emulation prevention bytes.
    fn payload(nal: &[u8], header: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut zeros = 0;
        for &byte in &nal[4 + header..] {
            if zeros >= 2 && byte == 3 {
                zeros = 0;
                continue;
            }
            out.push(byte);
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
        out
    }

    #[test]
    fn exp_golomb_reads_back() {
        let mut w = BitWriter::new();
        let unsigned = [0u32, 1, 2, 3, 7, 8, 255, 65_535, 1_000_000];
        let signed = [0i32, 1, -1, 2, -2, 26, -26, 1_000];
        for &value in &unsigned {
            w.ue(value);
        }
        for &value in &signed {
            w.se(value);
        }
        w.u(13, 0x1ABC);
        w.trailing();
        assert!(w.bit_len().is_multiple_of(8));
        let mut r = Reader {
            bytes: w.bytes(),
            at: 0,
        };
        for &value in &unsigned {
            assert_eq!(r.ue(), value);
        }
        for &value in &signed {
            assert_eq!(r.se(), value);
        }
        assert_eq!(r.u(13), 0x1ABC);
    }

    #[test]
    fn emulation_prevention_escapes_whole_bytes_only() {
        let mut w = BitWriter::new();
        for byte in [0u32, 0, 1, 0, 0, 0, 0, 0, 3, 0xFF] {
            w.u(8, byte);
        }
        // Three bits of a last byte: zero, not escaped.
        w.u(3, 0);
        let (bytes, bits) = nal(&[0x65], &w);
        assert_eq!(
            bytes,
            [
                0, 0, 0, 1, 0x65, 0, 0, 3, 1, 0, 0, 3, 0, 0, 3, 0, 3, 0xFF, 0
            ]
        );
        assert_eq!(bits, 18 * 8 + 3);
        assert_eq!(payload(&bytes, 1)[..10], [0, 0, 1, 0, 0, 0, 0, 0, 3, 0xFF]);
    }

    #[test]
    fn h264_sps_reads_as_written() {
        let stream = H264Stream::new(H264Profile::High, (1366, 768), 60, 30_000_000);
        assert_eq!((stream.width_mbs, stream.height_mbs), (86, 48));
        assert_eq!((stream.crop_right, stream.crop_bottom), (10, 0));
        let (sps, _) = stream.sps();
        assert_eq!(&sps[..5], &[0, 0, 0, 1, 0x67]);
        let bytes = payload(&sps, 1);
        let mut r = Reader {
            bytes: &bytes,
            at: 0,
        };
        assert_eq!(r.u(8), 100);
        r.u(8);
        assert_eq!(r.u(8), u32::from(stream.level_idc));
        assert_eq!(r.ue(), 0);
        assert_eq!((r.ue(), r.ue(), r.ue(), r.u(1), r.u(1)), (1, 0, 0, 0, 0));
        assert_eq!(r.ue(), H264_LOG2_MAX_FRAME_NUM - 4);
        assert_eq!((r.ue(), r.ue(), r.u(1)), (2, 1, 0));
        assert_eq!((r.ue(), r.ue()), (85, 47));
        assert_eq!((r.u(1), r.u(1), r.u(1)), (1, 1, 1));
        assert_eq!((r.ue(), r.ue(), r.ue(), r.ue()), (0, 5, 0, 0));
        // The queqiao parser agrees on the shape.
        let shape = crate::sps::shape(crate::Codec::H264, &sps).unwrap();
        assert_eq!((shape.width, shape.height, shape.bit_depth), (1366, 768, 8));
        assert!(!shape.chroma444);
    }

    #[test]
    fn hevc_parameter_sets_read_as_written() {
        let blocks = HevcBlocks {
            log2_ctb: 6,
            ..HevcBlocks::default()
        };
        let tools = HevcTools {
            sao: true,
            temporal_mvp: true,
            cu_qp_delta: true,
            p_as_b: true,
            ..HevcTools::default()
        };
        let stream = HevcStream::new(
            true,
            (2560, 1440),
            (2560, 1440),
            (blocks, tools),
            240,
            75_000_000,
        );
        assert_eq!(stream.level_idc, 183);
        assert_eq!(stream.ctbs(), 40 * 23);
        let (vps, _) = stream.vps();
        let (sps, _) = stream.sps();
        let (pps, _) = stream.pps();
        assert_eq!(&vps[4..6], &[0x40, 1]);
        assert_eq!(&sps[4..6], &[0x42, 1]);
        assert_eq!(&pps[4..6], &[0x44, 1]);
        let shape = crate::sps::shape(crate::Codec::H265, &sps).unwrap();
        assert_eq!(
            (shape.width, shape.height, shape.bit_depth),
            (2560, 1440, 10)
        );
        // A cropped size: whole 8x8 blocks coded, the rest cropped.
        let cropped = HevcStream::new(
            false,
            (1366, 766),
            (1368, 768),
            (HevcBlocks::default(), HevcTools::default()),
            60,
            10_000_000,
        );
        let (sps, _) = cropped.sps();
        let shape = crate::sps::shape(crate::Codec::H265, &sps).unwrap();
        assert_eq!((shape.width, shape.height, shape.bit_depth), (1366, 766, 8));
    }

    #[test]
    fn slice_headers_end_as_the_syntax_says() {
        // H.265 slice segment headers end byte-aligned; H.264's where the slice data starts, mid-byte.
        let hevc = HevcStream::new(
            false,
            (1920, 1080),
            (1920, 1088),
            (
                HevcBlocks::default(),
                HevcTools {
                    sao: true,
                    cu_qp_delta: true,
                    ..HevcTools::default()
                },
            ),
            60,
            10_000_000,
        );
        for (idr, poc) in [(true, 0), (false, 1), (false, 300)] {
            let (header, bits) = hevc.slice_header(idr, poc);
            assert_eq!(bits as usize, header.len() * 8);
            let bytes = payload(&header, 2);
            let mut r = Reader {
                bytes: &bytes,
                at: 0,
            };
            assert_eq!(r.u(1), 1);
            if idr {
                assert_eq!(r.u(1), 0);
            }
            assert_eq!((r.ue(), r.ue()), (0, if idr { 2 } else { 1 }));
            if !idr {
                assert_eq!(r.u(HEVC_LOG2_MAX_POC_LSB), poc % 256);
                assert_eq!((r.u(1), r.ue(), r.ue(), r.ue(), r.u(1)), (0, 1, 0, 0, 1));
            }
        }
        let h264 = H264Stream::new(H264Profile::Main, (1920, 1080), 60, 10_000_000);
        let (header, bits) = h264.slice_header(false, 258, 0);
        assert_eq!(header[4], 0x41);
        let bytes = payload(&header, 1);
        let mut r = Reader {
            bytes: &bytes,
            at: 0,
        };
        assert_eq!((r.ue(), r.ue(), r.ue()), (0, 5, 0));
        assert_eq!(r.u(H264_LOG2_MAX_FRAME_NUM), 258 % 256);
        // override, modification, adaptive marking, cabac_init_idc, qp delta, deblocking (ue 0, se 0, se 0).
        assert_eq!((r.u(1), r.u(1), r.u(1), r.ue(), r.se()), (0, 0, 0, 0, 0));
        assert_eq!((r.ue(), r.se(), r.se()), (0, 0, 0));
        assert_eq!(bits as usize, 5 * 8 + r.at);
    }

    /// A Constrained Baseline stream made of these headers and the simplest slice data there is (IDR pictures of
    /// I_PCM macroblocks: the samples as they are; P pictures of skipped macroblocks: the picture before), decoded by
    /// OpenH264: a real decoder takes the parameter sets and slice headers, crop and all.
    #[test]
    fn openh264_decodes_a_stream_with_these_headers() {
        let (width, height) = (200u32, 118u32);
        let stream = H264Stream::new(
            H264Profile::ConstrainedBaseline,
            (width, height),
            30,
            1_000_000,
        );
        assert_eq!((stream.crop_right, stream.crop_bottom), (8, 10));
        let macroblocks = stream.width_mbs * stream.height_mbs;
        // A picture: (IDR with this luma value, else skipped).
        let pictures = [Some(100u8), None, None, Some(150), None];
        let mut decoder = openh264::decoder::Decoder::new().unwrap();
        let (mut count, mut idrs, mut shown) = (0u32, 0u32, Vec::new());
        for luma in pictures {
            let mut data = Vec::new();
            let idr = luma.is_some();
            if idr {
                count = 0;
                data.extend_from_slice(&stream.sps().0);
                data.extend_from_slice(&stream.pps().0);
            }
            let mut w = stream.slice_header_bits(idr, count, idrs % 2);
            match luma {
                Some(luma) => {
                    for _ in 0..macroblocks {
                        w.ue(25); // mb_type: I_PCM
                        while !w.bit_len().is_multiple_of(8) {
                            w.bit(false); // pcm_alignment_zero_bit
                        }
                        for _ in 0..256 {
                            w.u(8, u32::from(luma));
                        }
                        for _ in 0..128 {
                            w.u(8, 128);
                        }
                    }
                    idrs += 1;
                }
                None => w.ue(macroblocks), // mb_skip_run: every macroblock
            }
            w.trailing();
            data.extend_from_slice(&nal(&[h264_slice_nal_header(idr)], &w).0);
            count += 1;
            use openh264::formats::YUVSource;
            if let Some(yuv) = decoder.decode(&data).unwrap() {
                assert_eq!(yuv.dimensions(), (width as usize, height as usize));
                let stride = yuv.strides().0;
                // The bottom-right sample shown: inside the crop.
                shown.push(yuv.y()[(height as usize - 1) * stride + width as usize - 1]);
            }
        }
        assert_eq!(shown, [100, 100, 100, 150, 150]);
    }

    #[test]
    fn levels_follow_the_tables() {
        let mbs = |w: u32, h: u32| (w.div_ceil(16), h.div_ceil(16));
        let (w, h) = mbs(1920, 1080);
        assert_eq!(h264_level(H264Profile::High, w, h, 30, 10_000_000), 40);
        assert_eq!(h264_level(H264Profile::High, w, h, 60, 10_000_000), 42);
        let (w, h) = mbs(3840, 2160);
        assert_eq!(h264_level(H264Profile::High, w, h, 60, 50_000_000), 52);
        let (w, h) = mbs(2560, 1440);
        assert_eq!(h264_level(H264Profile::High, w, h, 240, 75_000_000), 60);
        // Wider than any level: the highest.
        assert_eq!(h264_level(H264Profile::High, 1100, 10, 30, 1_000_000), 62);
        assert_eq!(hevc_level(1920, 1080, 60, 10_000_000), 123);
        assert_eq!(hevc_level(3840, 2160, 60, 40_000_000), 153);
        assert_eq!(hevc_level(3840, 2160, 60, 50_000_000), 156);
        assert_eq!(hevc_level(1280, 720, 30, 3_000_000), 93);
    }
}
