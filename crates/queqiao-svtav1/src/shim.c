// Queqiao's shim over SVT-AV1's encoder: the real-time settings in one place, and a plain C interface for Rust
// (src/lib.rs) instead of mirroring SVT-AV1's large configuration structure.
//
// The settings, for a remote desktop over a network whose estimate changes:
// - RTC mode with a flat low-delay structure (hierarchical_levels 0): each picture refers to the one before, none waits
//   for a later one, no look-ahead: a picture comes out as soon as it is encoded.
// - Constant bitrate at the session's estimate, changed between pictures (RATE_CHANGE_EVENT on the next one).
// - No keyframe by schedule: the first, and those asked for (the viewer after a loss), forced per picture.
// - Screen-content coding on (palette and intra block copy: text and flat areas, what a desktop is made of).
// - BT.709 in limited range, as the agent's converter makes it (cpu_convert.rs) and the viewers expect.
// - 8-bit 4:2:0 in three planes.

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "EbSvtAv1Enc.h"

typedef struct QqSvt {
    EbComponentType* handle;
    EbSvtAv1EncConfiguration config;
    EbBufferHeaderType input;
    EbSvtIOFormat planes;
    // The packet handed out last, released at the next qq_svt_receive (or at the end).
    EbBufferHeaderType* packet;
    // The bitrate in force (or asked for last), and a change for the next picture (0: none). The agent sets the rate
    // after each estimate; a change that is no change is not sent (each restarts SVT-AV1's rate-control buffer).
    uint32_t bitrate;
    uint32_t next_bitrate;
    SvtAv1RateInfo rate;
    EbPrivDataNode rate_node;
    bool initialised;
} QqSvt;

static void say(char* error, size_t error_len, const char* what, EbErrorType code) {
    if (error && error_len) {
        snprintf(error, error_len, "SVT-AV1: %s (0x%08x)", what, (unsigned)code);
    }
}

void qq_svt_close(QqSvt* s);

int qq_svt_open(QqSvt** out, uint32_t width, uint32_t height, uint32_t fps, uint32_t bitrate, int32_t preset,
                uint32_t parallelism, char* error, size_t error_len) {
    *out = NULL;
    QqSvt* s = calloc(1, sizeof(QqSvt));
    if (!s) {
        say(error, error_len, "out of memory", 0);
        return -1;
    }
    EbErrorType code = svt_av1_enc_init_handle(&s->handle, &s->config);
    if (code != EB_ErrorNone) {
        say(error, error_len, "svt_av1_enc_init_handle", code);
        free(s);
        return -1;
    }
    EbSvtAv1EncConfiguration* c = &s->config;
    c->source_width = width;
    c->source_height = height;
    c->frame_rate_numerator = fps ? fps : 30;
    c->frame_rate_denominator = 1;
    c->encoder_bit_depth = 8;
    c->encoder_color_format = EB_YUV420;
    c->enc_mode = (int8_t)preset;
    c->rtc = true;
    c->pred_structure = LOW_DELAY;
    c->hierarchical_levels = 0;
    c->rate_control_mode = SVT_AV1_RC_MODE_CBR;
    c->target_bit_rate = bitrate;
    c->intra_period_length = -1;
    c->look_ahead_distance = 0;
    c->scene_change_detection = 0;
    c->screen_content_mode = 1;
    c->force_key_frames = true;
    c->level_of_parallelism = parallelism;
    c->color_primaries = EB_CICP_CP_BT_709;
    c->transfer_characteristics = EB_CICP_TC_BT_709;
    c->matrix_coefficients = EB_CICP_MC_BT_709;
    c->color_range = EB_CR_STUDIO_RANGE;
    code = svt_av1_enc_set_parameter(s->handle, c);
    if (code != EB_ErrorNone) {
        say(error, error_len, "svt_av1_enc_set_parameter", code);
        qq_svt_close(s);
        return -1;
    }
    code = svt_av1_enc_init(s->handle);
    if (code != EB_ErrorNone) {
        say(error, error_len, "svt_av1_enc_init", code);
        qq_svt_close(s);
        return -1;
    }
    s->initialised = true;
    s->bitrate = bitrate;
    *out = s;
    return 0;
}

// One picture: `y` is `height` rows `y_stride` bytes apart, `u` and `v` `height / 2` rows `uv_stride` apart (SVT-AV1
// copies them before this returns). `keyframe`: a key frame (with its sequence header) asked for.
int qq_svt_send(QqSvt* s, const uint8_t* y, const uint8_t* u, const uint8_t* v, uint32_t y_stride,
                uint32_t uv_stride, int64_t pts, int keyframe, char* error, size_t error_len) {
    s->planes.luma = (uint8_t*)y;
    s->planes.cb = (uint8_t*)u;
    s->planes.cr = (uint8_t*)v;
    s->planes.y_stride = y_stride;
    s->planes.cb_stride = uv_stride;
    s->planes.cr_stride = uv_stride;
    memset(&s->input, 0, sizeof(s->input));
    s->input.size = sizeof(EbBufferHeaderType);
    s->input.p_buffer = (uint8_t*)&s->planes;
    uint32_t height = s->config.source_height;
    s->input.n_filled_len = y_stride * height + uv_stride * (height / 2) * 2;
    s->input.n_alloc_len = s->input.n_filled_len;
    s->input.pts = pts;
    s->input.pic_type = keyframe ? EB_AV1_KEY_PICTURE : EB_AV1_INVALID_PICTURE;
    if (s->next_bitrate) {
        s->rate.seq_qp = 0;
        s->rate.target_bit_rate = s->next_bitrate;
        s->rate_node.node_type = RATE_CHANGE_EVENT;
        s->rate_node.data = &s->rate;
        s->rate_node.size = sizeof(s->rate);
        s->rate_node.next = NULL;
        s->input.p_app_private = &s->rate_node;
        s->next_bitrate = 0;
    }
    EbErrorType code = svt_av1_enc_send_picture(s->handle, &s->input);
    if (code != EB_ErrorNone) {
        say(error, error_len, "svt_av1_enc_send_picture", code);
        return -1;
    }
    return 0;
}

// The next packet, if one is ready (1; 0: none yet; -1: an error). The packet's bytes stay valid until the next call.
int qq_svt_receive(QqSvt* s, const uint8_t** data, size_t* len, int* keyframe, int64_t* pts, char* error,
                   size_t error_len) {
    if (s->packet) {
        svt_av1_enc_release_out_buffer(&s->packet);
        s->packet = NULL;
    }
    EbBufferHeaderType* packet = NULL;
    EbErrorType code = svt_av1_enc_get_packet(s->handle, &packet, 0);
    if (code == EB_NoErrorEmptyQueue || !packet) {
        return 0;
    }
    if (code != EB_ErrorNone) {
        say(error, error_len, "svt_av1_enc_get_packet", code);
        return -1;
    }
    s->packet = packet;
    *data = packet->p_buffer;
    *len = packet->n_filled_len;
    *keyframe = packet->pic_type == EB_AV1_KEY_PICTURE || packet->pic_type == EB_AV1_INTRA_ONLY_PICTURE;
    *pts = packet->pts;
    return 1;
}

// The bitrate (bits per second) from the next picture on.
void qq_svt_set_bitrate(QqSvt* s, uint32_t bitrate) {
    if (bitrate == 0 || bitrate == s->bitrate) {
        return;
    }
    s->bitrate = bitrate;
    s->next_bitrate = bitrate;
}

// Ends the stream (the pictures still in it are dropped) and frees everything.
void qq_svt_close(QqSvt* s) {
    if (!s) {
        return;
    }
    if (s->packet) {
        svt_av1_enc_release_out_buffer(&s->packet);
        s->packet = NULL;
    }
    if (s->initialised) {
        EbBufferHeaderType eos;
        memset(&eos, 0, sizeof(eos));
        eos.size = sizeof(EbBufferHeaderType);
        eos.flags = EB_BUFFERFLAG_EOS;
        eos.pic_type = EB_AV1_INVALID_PICTURE;
        if (svt_av1_enc_send_picture(s->handle, &eos) == EB_ErrorNone) {
            for (;;) {
                EbBufferHeaderType* packet = NULL;
                EbErrorType code = svt_av1_enc_get_packet(s->handle, &packet, 1);
                if (code != EB_ErrorNone || !packet) {
                    break;
                }
                bool last = packet->flags & EB_BUFFERFLAG_EOS;
                svt_av1_enc_release_out_buffer(&packet);
                if (last) {
                    break;
                }
            }
        }
        svt_av1_enc_deinit(s->handle);
    }
    if (s->handle) {
        svt_av1_enc_deinit_handle(s->handle);
    }
    free(s);
}
