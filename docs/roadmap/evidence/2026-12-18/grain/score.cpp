// Linux x86-64。只对解码出的可见 I420 副本做展示试验，不回写参考图。
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>

constexpr int W = 2560, H = 1440, N = W * H, L = N * 3 / 2;
unsigned char src[L], raw[L], old_src[N], old_raw[N], view[L];

bool moving(int x, int y) {
    int changes = 0;
    for (int dy = 0; dy < 16; dy += 2) {
        for (int dx = 0; dx < 16; dx += 2) {
            int k = (y + dy) * W + x + dx;
            changes += std::abs(raw[k] - old_raw[k]) > 3;
        }
    }
    return changes >= 32;
}

#include "restore.hpp"

void adjust(int x, int y, int plane, int chroma_limit) {
    int scale = plane == 0 ? 1 : 2;
    int w = W / scale;
    int end_y = std::min((y + 16) / scale, H / scale - 1);
    int end_x = std::min((x + 16) / scale, w - 1);
    for (int row = std::max(y / scale, 1); row < end_y; ++row) {
        for (int col = std::max(x / scale, 1); col < end_x; ++col) {
            int k = plane + row * w + col;
            auto contribution = [&](int step) {
                int diff = raw[k + step] - raw[k], distance = std::abs(diff);
                if (distance < (plane == 0 ? 14 : chroma_limit)) return 12 * diff;
                if (plane == 0 && chroma_limit && distance >= 24) return -3 * diff;
                return 0;
            };
            int sum = contribution(-w) + contribution(w) + contribution(-1) + contribution(1);
            int offset = (sum + 32) >> 6;
            if (plane == 0 && chroma_limit) offset = std::clamp(offset, -6, 6);
            view[k] = std::clamp(raw[k] + offset, 0, 255);
        }
    }
}

void present(int chroma_limit) {
    for (int y = 0; y < H; y += 16) {
        for (int x = 0; x < W; x += 16) {
            if (!moving(x, y)) continue;
            adjust(x, y, 0, chroma_limit);
            if (chroma_limit) {
                adjust(x, y, N, chroma_limit);
                adjust(x, y, N + N / 4, chroma_limit);
            }
        }
    }
}

int square(int x) { return x * x; }

int main(int argc, char **argv) {
    static_assert(sizeof(long) >= 8);
    if (argc == 3 && std::strcmp(argv[1], "--fit") == 0) return restore::calibrate(argv[2]);
    if (argc != 4 && argc != 5) return 2;
    if (argc == 5) {
        FILE *params = std::fopen(argv[4], "r");
        if (!params) return 7;
        for (auto &w : restore::weights) if (!w.read(params)) return 8;
        std::fclose(params);
    }
    FILE *source = std::fopen(argv[1], "rb"), *plan = std::fopen(argv[2], "r");
    if (!source || !plan) return 3;
    int limit = std::atoi(argv[3]);
    std::puts("frame_id,y_sse,change_sse,still_sse,u_sse,v_sse,change_n,raw_change_sse,"
              "edge_sse,change_edge_sse,change_grad_sse,post_us");
    int prior = -1, repeated = 0;
    for (int id = 8; id <= 712; ++id) {
        int key, q;
        if (std::fscanf(plan, "%d %*s %d", &key, &q) != 2 || key + 8 != id) return 4;
        if (std::fread(src, 1, L, source) != L || std::fread(raw, 1, L, stdin) != L) return 5;
        repeated = q == prior ? repeated + 1 : 0;
        prior = q;
        auto start = std::chrono::steady_clock::now();
        std::memcpy(view, raw, L);
        if (q >= 3 && q <= 32 && repeated >= 2) {
            if (argc == 5) restore::present();
            else if (limit >= 0) present(limit);
        }
        std::memcpy(old_raw, raw, N);
        auto duration = std::chrono::steady_clock::now() - start;
        long us = std::chrono::duration_cast<std::chrono::microseconds>(duration).count();
        long y = 0, motion = 0, u = 0, v = 0, cnt = 0, unfiltered = 0;
        long edge = 0, changed_edge = 0, gradient = 0;
        for (int k = 0; k < N; ++k) {
            const int d = src[k] - view[k];
            const bool changed = src[k] != old_src[k] || id == 8;
            cnt += changed;
            y += square(d);
            if (changed) {
                motion += square(d);
                unfiltered += square(src[k] - raw[k]);
            }
            for (int h : {1, W}) {
                if (k < h || (h == 1 && k % W == 0)) continue;
                const int g = src[k] - src[k - h];
                if (changed) gradient += square(g - (view[k] - view[k - h]));
                if (std::abs(g) >= 32) {
                    edge += square(d);
                    if (changed) changed_edge += square(d);
                }
            }
        }
        for (int k = N; k < N + N / 4; ++k) u += square(src[k] - view[k]);
        for (int k = N + N / 4; k < L; ++k) v += square(src[k] - view[k]);
        std::memcpy(old_src, src, N);
        std::printf("%d,%ld,%ld,%ld,%ld,%ld,%ld,%ld,%ld,%ld,%ld,%ld\n", id, y, motion,
                    y - motion, u, v, cnt, unfiltered, edge, changed_edge, gradient, us);
    }
    if (std::getc(stdin) != EOF || std::getc(source) != EOF) return 6;
}
