// 试验夹具。只在 score.cpp 的可见区域工作。Y 一组权重，U 与 V 共用另一组。
// 每个邻点只按方向组和亮度或色度差归类。位置、帧号与目标像素不参与预测。
#include <array>
#include <cmath>

namespace restore {
constexpr int bins = 6, features = 2 * bins;
using Row = std::array<int, features>;

int bin(int d) {
    int v = std::abs(d);
    return (v >= 5) + (v >= 10) + (v >= 16) + (v >= 24) + (v >= 48);
}

struct Regression {
    long long gram[features][features] = {}, rhs[features] = {};

    void observe(int k, int w, bool luma) {
        Row x{};
        int weight = 1;
        for (int h : {1, -1, w, -w}) {
            int diff = raw[k + h] - raw[k];
            x[bin(diff)] += diff;
            if (luma && std::abs(src[k] - src[k + h]) >= 32) weight += 3;
        }
        for (int h : {w + 1, w - 1, 1 - w, -w - 1}) {
            int diff = raw[k + h] - raw[k];
            x[bins + bin(diff)] += diff;
        }
        for (int j = 0; j < features; ++j) {
            if (!x[j]) continue;
            int v = weight * x[j];
            for (int i = 0; i < features; ++i) gram[j][i] += v * x[i];
            rhs[j] += v * (src[k] - raw[k]);
        }
    }

    // 仅校准时解正规方程。对角加一以处理从未出现的差值区间。
    void write() const {
        double a[features][features + 1];
        for (int j = 0; j < features; ++j) {
            for (int i = 0; i < features; ++i) a[j][i] = double(gram[j][i]);
            a[j][features] = double(rhs[j]);
            a[j][j] += 1;
        }
        for (int j = 0; j < features; ++j) {
            double pivot = a[j][j];
            for (int k = j; k <= features; ++k) a[j][k] /= pivot;
            for (int r = 0; r < features; ++r) {
                if (r == j) continue;
                double scale = a[r][j];
                for (int k = j; k <= features; ++k) a[r][k] -= a[j][k] * scale;
            }
        }
        for (int j = 0; j < features; ++j) {
            int value = int(std::round(a[j][features] * 1024));
            std::printf("%d%c", value, j + 1 == features ? '\n' : ' ');
        }
    }
};

struct Lookup {
    int axis[511], diagonal[511];

    bool read(FILE *f) {
        Row c{};
        for (auto &v : c) {
            if (std::fscanf(f, "%d", &v) != 1 || v < -1024 || v > 1024) return false;
        }
        for (int d = -255; d <= 255; ++d) {
            axis[255 + d] = c[bin(d)] * d;
            diagonal[255 + d] = c[bins + bin(d)] * d;
        }
        return true;
    }

    void show(int k, int w) const {
        const auto *p = raw + k;
        const auto *a = axis + (255 - *p);
        const auto *b = diagonal + (255 - *p);
        int sum = a[p[1]] + a[p[-1]] + a[p[w]] + a[p[-w]] +
                  b[p[w + 1]] + b[p[w - 1]] + b[p[1 - w]] + b[p[-w - 1]];
        int offset = std::clamp((sum + 512) >> 10, -8, 8);
        view[k] = std::clamp(*p + offset, 0, 255);
    }
};

Lookup weights[2];

template <class Visit>
void blocks(Visit visit) {
    for (int y = 0; y < H; y += 16) {
        for (int x = 0; x < W; x += 16) {
            if (!moving(x, y)) continue;
            for (int p : {0, N, N + N / 4}) {
                int s = p == 0 ? 1 : 2, w = W / s;
                int stop_y = std::min(H / s - 1, (y + 16) / s);
                int stop_x = std::min(w - 1, (x + 16) / s);
                for (int row = std::max(y / s, 1); row < stop_y; ++row) {
                    for (int col = std::max(x / s, 1); col < stop_x; ++col) {
                        visit(p + row * w + col, w, p != 0);
                    }
                }
            }
        }
    }
}

int calibrate(const char *path) {
    FILE *source = std::fopen(path, "rb");
    if (!source) return 3;
    Regression model[2];
    for (int id = 8; id <= 122; ++id) {
        if (std::fread(src, 1, L, source) != L || std::fread(raw, 1, L, stdin) != L) return 5;
        if (id >= 63) {
            blocks([&](int k, int w, bool chroma) { model[chroma].observe(k, w, !chroma); });
        }
        std::memcpy(old_raw, raw, N);
    }
    for (const auto &m : model) m.write();
    return 0;
}

void present() {
    blocks([](int k, int w, bool chroma) { weights[chroma].show(k, w); });
}
} // namespace restore
