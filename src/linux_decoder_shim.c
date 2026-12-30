#include <libavcodec/avcodec.h>
#include <libavutil/frame.h>
#include <libavutil/imgutils.h>
#include <libavutil/mem.h>
#include <libavutil/pixfmt.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct RustCamDecoder {
    AVCodecContext *ctx;
    AVCodecParserContext *parser;
    AVPacket *pkt;
    AVFrame *frame;
    int codec_is_hevc;
    int low_latency;
    /* Contiguous NV12 scratch buffer when decoding non-NV12 formats (YUV420P/YUVJ420P) */
    uint8_t *nv12_buf;
    size_t nv12_cap;
} RustCamDecoder;

typedef void (*RustCamFrameCallback)(
    void *user_data,
    const uint8_t *y_plane,
    int y_stride,
    const uint8_t *u_plane,
    int u_stride,
    const uint8_t *v_plane,
    int v_stride,
    int is_nv12,
    int width,
    int height
);

RustCamDecoder *rc_dec_create(int codec_is_hevc, int low_latency) {
    enum AVCodecID cid = codec_is_hevc ? AV_CODEC_ID_HEVC : AV_CODEC_ID_H264;
    const AVCodec *codec = avcodec_find_decoder(cid);
    if (!codec) {
        return NULL;
    }

    RustCamDecoder *dec = (RustCamDecoder *)calloc(1, sizeof(RustCamDecoder));
    if (!dec) {
        return NULL;
    }
    dec->codec_is_hevc = codec_is_hevc ? 1 : 0;
    dec->low_latency = low_latency ? 1 : 0;

    dec->ctx = avcodec_alloc_context3(codec);
    if (!dec->ctx) {
        free(dec);
        return NULL;
    }

    dec->ctx->thread_count = 1;
    if (low_latency) {
        dec->ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
        dec->ctx->flags2 |= AV_CODEC_FLAG2_FAST;
    }
    dec->ctx->err_recognition = 0;

    if (avcodec_open2(dec->ctx, codec, NULL) < 0) {
        avcodec_free_context(&dec->ctx);
        free(dec);
        return NULL;
    }

    dec->parser = av_parser_init(cid);
    dec->pkt = av_packet_alloc();
    dec->frame = av_frame_alloc();
    if (!dec->pkt || !dec->frame) {
        if (dec->parser) av_parser_close(dec->parser);
        if (dec->pkt) av_packet_free(&dec->pkt);
        if (dec->frame) av_frame_free(&dec->frame);
        avcodec_free_context(&dec->ctx);
        free(dec);
        return NULL;
    }

    return dec;
}

void rc_dec_destroy(RustCamDecoder *dec) {
    if (!dec) return;
    if (dec->nv12_buf) free(dec->nv12_buf);
    if (dec->frame) av_frame_free(&dec->frame);
    if (dec->pkt) av_packet_free(&dec->pkt);
    if (dec->parser) av_parser_close(dec->parser);
    if (dec->ctx) avcodec_free_context(&dec->ctx);
    free(dec);
}

static int drain_frames(
    RustCamDecoder *dec,
    RustCamFrameCallback cb,
    void *user_data,
    int *out_w,
    int *out_h,
    int *out_count
) {
    while (1) {
        int ret = avcodec_receive_frame(dec->ctx, dec->frame);
        if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF) {
            return 0;
        }
        if (ret < 0) {
            return ret;
        }

        int w = dec->frame->width;
        int h = dec->frame->height;
        if (w > 0 && h > 0) {
            *out_w = w;
            *out_h = h;
            *out_count += 1;

            if (cb) {
                int fmt = dec->frame->format;
                if (fmt == AV_PIX_FMT_NV12) {
                    cb(
                        user_data,
                        dec->frame->data[0],
                        dec->frame->linesize[0],
                        dec->frame->data[1],
                        dec->frame->linesize[1],
                        NULL,
                        0,
                        1,
                        w,
                        h
                    );
                } else if (
                    fmt == AV_PIX_FMT_YUV420P ||
                    fmt == AV_PIX_FMT_YUVJ420P
                ) {
                    cb(
                        user_data,
                        dec->frame->data[0],
                        dec->frame->linesize[0],
                        dec->frame->data[1],
                        dec->frame->linesize[1],
                        dec->frame->data[2],
                        dec->frame->linesize[2],
                        0,
                        w,
                        h
                    );
                }
            }
        }
        av_frame_unref(dec->frame);
    }
}

/*
 * Decodes one Annex-B access unit (typically one complete video frame).
 * Returns number of decoded frames (>= 0) on success, or negative on fatal error.
 */
int rc_dec_decode_au(
    RustCamDecoder *dec,
    const uint8_t *data,
    size_t len,
    RustCamFrameCallback cb,
    void *user_data,
    int *out_w,
    int *out_h
) {
    if (!dec || !data || len == 0) {
        return 0;
    }

    int count = 0;
    int w = 0, h = 0;

    /* Feed complete Annex-B access unit directly first (zero parser buffering delay!). */
    if (av_new_packet(dec->pkt, (int)len) < 0) {
        return -1;
    }
    memcpy(dec->pkt->data, data, len);

    int send_ret = avcodec_send_packet(dec->ctx, dec->pkt);
    av_packet_unref(dec->pkt);

    /* Ignore recoverable bitstream errors caused by packet loss / mid-stream join. */
    if (send_ret < 0 && send_ret != AVERROR(EAGAIN)) {
        if (send_ret == AVERROR_INVALIDDATA) {
            return 0;
        }
    }

    drain_frames(dec, cb, user_data, &w, &h, &count);

    if (out_w) *out_w = w;
    if (out_h) *out_h = h;
    return count;
}
