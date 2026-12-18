// SPDX-License-Identifier: LGPL-2.1-or-later
// Only a seekable inherited file handle and a pipe for opaque BGRA pixels.
// No media pathname, URL, process launch, audio, encoder or output file.
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <fcntl.h>
#include <io.h>
#include <errno.h>
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavutil/imgutils.h>
#include <libswscale/swscale.h>

#define MAX_PIXELS (4096 * 2160)
#define MAX_FILE (512LL << 20)
#define BUFFER_SIZE (64 * 1024)

static int receive_bytes(void *fp, uint8_t *buf, int n) {
    int got = (int)fread(buf, 1, n, fp);
    return got ? got : ferror((FILE *)fp) ? AVERROR(EIO) : AVERROR_EOF;
}

static int64_t seek_bytes(void *fp, int64_t off, int whence) {
    whence &= ~AVSEEK_FORCE;
    if (whence == AVSEEK_SIZE) return _filelengthi64(_fileno((FILE *)fp));
    if (whence != SEEK_SET && whence != SEEK_CUR && whence != SEEK_END)
        return AVERROR(EINVAL);
    if (_fseeki64(fp, off, whence)) return AVERROR(EIO);
    return _ftelli64(fp);
}

static int no_external_files(AVFormatContext *s, AVIOContext **pb,
        const char *url, int flags, AVDictionary **options) {
    return AVERROR(EACCES);
}

static int valid_size(int w, int h) {
    return w > 0 && h > 0 && w <= 4096 && h <= 4096 && w*h <= MAX_PIXELS;
}

typedef struct {
    AVFrame *frame;
    struct SwsContext *scale;
    uint8_t *pixels;
    int width, height, count;
} Display;

static int output_frames(AVCodecContext *decoder, Display *out) {
    AVFrame *f = out->frame;
    for (;;) {
        int err = avcodec_receive_frame(decoder, f);
        if (err == AVERROR(EAGAIN) || err == AVERROR_EOF) return 0;
        if (err < 0 || !valid_size(f->width, f->height) || ++out->count > 216000 ||
            (f->flags & AV_FRAME_FLAG_CORRUPT)) return -1;
        out->scale = sws_getCachedContext(out->scale, f->width, f->height, f->format,
            out->width, out->height, AV_PIX_FMT_BGRA, SWS_BILINEAR, NULL, NULL, NULL);
        if (!out->scale) return -1;
        uint8_t *dst[4] = {out->pixels, NULL, NULL, NULL};
        int pitch[4] = {out->width * 4, 0, 0, 0};
        const int matrix = f->colorspace == AVCOL_SPC_BT709 ? SWS_CS_ITU709 : SWS_CS_DEFAULT;
        const int *coef = sws_getCoefficients(matrix);
        sws_setColorspaceDetails(out->scale, coef, f->color_range == AVCOL_RANGE_JPEG,
                                 coef, 1, 0, 1 << 16, 1 << 16);
        if (sws_scale(out->scale, (const uint8_t * const *)f->data, f->linesize,
                      0, f->height, dst, pitch) != out->height) return -1;
        av_frame_unref(f);
        size_t bytes = (size_t)pitch[0] * out->height;
        if (fwrite(out->pixels, 1, bytes, stdout) != bytes) return -1;
    }
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    Display out = {.width = atoi(argv[1]), .height = atoi(argv[2])};
    if (!valid_size(out.width, out.height)) return 2;
    int64_t size = _filelengthi64(_fileno(stdin));
    if (size < 12 || size > MAX_FILE) return 2;
    _setmode(_fileno(stdin), _O_BINARY);
    _setmode(_fileno(stdout), _O_BINARY);
    setvbuf(stdout, NULL, _IONBF, 0);
    av_log_set_level(AV_LOG_ERROR);
    av_max_alloc(128U << 20);
    int status = 3, index = -1;
    AVFormatContext *demux = avformat_alloc_context();
    AVCodecContext *decoder = NULL;
    AVPacket *packet = av_packet_alloc();
    out.frame = av_frame_alloc();
    uint8_t *buffer = av_malloc(BUFFER_SIZE);
    AVIOContext *io = buffer ? avio_alloc_context(buffer, BUFFER_SIZE, 0, stdin,
                                                  receive_bytes, NULL, seek_bytes) : NULL;
    if (!io) av_free(buffer);
    if (!demux || !io || !out.frame || !packet) goto cleanup;
    demux->pb = io;
    demux->flags |= AVFMT_FLAG_CUSTOM_IO;
    demux->io_open = no_external_files;
    demux->max_streams = 32;
    const AVInputFormat *mov = av_find_input_format("mov");
    if (!mov || avformat_open_input(&demux, NULL, mov, NULL) < 0) goto cleanup;
    for (unsigned int i = 0; i < demux->nb_streams; ++i) {
        AVCodecParameters *par = demux->streams[i]->codecpar;
        if (par->codec_type != AVMEDIA_TYPE_VIDEO ||
            (demux->streams[i]->disposition & AV_DISPOSITION_ATTACHED_PIC)) continue;
        if (par->codec_id != AV_CODEC_ID_H264 && par->codec_id != AV_CODEC_ID_HEVC &&
            par->codec_id != AV_CODEC_ID_VP9 && par->codec_id != AV_CODEC_ID_AV1) continue;
        if (!valid_size(par->width, par->height)) goto cleanup;
        const AVCodec *codec = avcodec_find_decoder(par->codec_id);
        if (!codec) continue;
        decoder = avcodec_alloc_context3(codec);
        if (!decoder || avcodec_parameters_to_context(decoder, par) < 0) goto cleanup;
        decoder->max_pixels = MAX_PIXELS;
        decoder->thread_count = 4;
        decoder->err_recognition = AV_EF_EXPLODE;
        if (avcodec_open2(decoder, codec, NULL) < 0) goto cleanup;
        index = (int)i;
        break;
    }
    if (index < 0) goto cleanup;
    out.pixels = av_malloc((size_t)out.width * out.height * 4 + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!out.pixels) goto cleanup;
    for (;;) {
        int err = av_read_frame(demux, packet);
        if (err == AVERROR_EOF) break;
        if (err < 0) goto cleanup;
        if (packet->stream_index == index &&
            (packet->size > (8 << 20) || avcodec_send_packet(decoder, packet) < 0 ||
             output_frames(decoder, &out))) goto cleanup;
        av_packet_unref(packet);
    }
    if (avcodec_send_packet(decoder, NULL) < 0 || output_frames(decoder, &out)) goto cleanup;
    if (out.count > 0) status = 0;
cleanup:
    sws_freeContext(out.scale);
    av_free(out.pixels);
    av_frame_free(&out.frame);
    av_packet_free(&packet);
    avcodec_free_context(&decoder);
    avformat_close_input(&demux);
    if (io) av_freep(&io->buffer);
    avio_context_free(&io);
    return status;
}
