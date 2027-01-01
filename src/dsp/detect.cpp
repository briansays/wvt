#include "dsp/detect.h"

#include "dsp/dsp.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <numeric>

namespace {

inline double dB(double p) { return 10.0 * std::log10(std::max(p, 1e-30)); }

// The value at fraction q (0 to 1) of v (a copy is sorted in part).
double percentile(std::vector<double> v, double q) {
    if (v.empty()) return 0;
    const size_t k = std::min(v.size() - 1, (size_t)std::llround(q * (double)(v.size() - 1)));
    std::nth_element(v.begin(), v.begin() + (ptrdiff_t)k, v.end());
    return v[k];
}

}  // namespace

// --------------------------------------------------------------------------
// The noise floor
// --------------------------------------------------------------------------
double detectNoiseFloor(const DetectGrid& g, int ka, int kb, int64_t fftsPerRow) {
    const int64_t rows = g.rows;
    const int64_t step = std::max<int64_t>(1, rows / 4096);
    std::vector<double> nb((size_t)(kb - ka));
    parallelFor(kb - ka, [&](int b, int e) {
        std::vector<double> col;
        for (int k = b; k < e; ++k) {
            col.clear();
            for (int64_t rw = 0; rw < rows; rw += step) col.push_back(g.row(rw)[ka + k]);
            nb[k] = percentile(std::move(col), 0.2);
        }
    }, 16);
    // Corrected like the pulse floor for the average of F FFTs.
    const double kk = (double)fftsPerRow, z = -0.8416;
    const double c = std::pow(1 - 1 / (9 * kk) + z * std::sqrt(1 / (9 * kk)), 3);
    return percentile(nb, 0.25) / std::max(0.05, c);
}

// --------------------------------------------------------------------------
// Groups of cells
// --------------------------------------------------------------------------
void DetectGroup::add(int64_t rw, int k, double v) {
    r0 = std::min(r0, rw);
    r1 = std::max(r1, rw);
    if (occ.empty()) {
        k0 = k1 = k;
        occ.assign(1, 0);
    } else if (k < k0) {
        occ.insert(occ.begin(), (size_t)(k0 - k), 0);
        k0 = k;
    } else if (k > k1) {
        occ.resize((size_t)(k - k0 + 1), 0);
        k1 = k;
    }
    ++occ[(size_t)(k - k0)];
    ++cells;
    sum += v;
    sumK += v * k;
    peak = std::max(peak, v);
}

void DetectGroup::merge(const DetectGroup& o) {
    if (o.occ.empty()) return;
    if (occ.empty()) {
        *this = o;
        return;
    }
    const int nk0 = std::min(k0, o.k0), nk1 = std::max(k1, o.k1);
    std::vector<int> m((size_t)(nk1 - nk0 + 1), 0);
    for (size_t i = 0; i < occ.size(); ++i) m[(size_t)(k0 - nk0) + i] += occ[i];
    for (size_t i = 0; i < o.occ.size(); ++i) m[(size_t)(o.k0 - nk0) + i] += o.occ[i];
    occ.swap(m);
    k0 = nk0;
    k1 = nk1;
    r0 = std::min(r0, o.r0);
    r1 = std::max(r1, o.r1);
    cells += o.cells;
    sum += o.sum;
    sumK += o.sumK;
    peak = std::max(peak, o.peak);
}

void DetectGroup::band(int& a, int& b) const {
    const int need = std::max(1, (int)std::ceil(0.02 * *std::max_element(occ.begin(), occ.end())));
    a = 0;
    b = (int)occ.size() - 1;
    while (a < b && occ[(size_t)a] < need) ++a;
    while (b > a && occ[(size_t)b] < need) --b;
    a += k0;
    b += k0;
}

DetectGroupStatus detectGroups(const DetectGrid& g, const DetectGroupParams& p, const std::function<bool()>& cancelled,
                               std::vector<DetectGroup>& out, std::vector<int>* owner) {
    using Acc = DetectGroup;
    const int64_t rows = g.rows;
    const int ka = p.ka, kb = p.kb;
    const double thr = p.thr;
    const int64_t gapR = p.gapRows;
    const int gapB = p.gapBins;

    // Pass 1: the runs of cells over the threshold in each row (joined across
    // gaps of up to gapB bins), and the tracks that link them from row to row.
    // A run continues the track (that ended up to gapR rows before) that it
    // overlaps most, and each track continues into one run only. Thus where
    // two signals cross, one track continues and the other ends; pass 2 joins
    // that one again to its continuation after the crossing.
    //
    // A track keeps its band and the drift of its center (bins per row), so
    // that a track that moves (a chirp) is looked for where it will be.
    struct Track {
        int64_t lastRow = 0;
        double a = 0, b = 0;  // its band in its last row: bins [a, b)
        double vel = 0;   // bins per row
        int64_t rowsOn = 0;
        int wide = 0;     // rows in a row in which its run was much wider than its band
        int split = -1;   // the settled track whose cells out of its band started it, or -1
        Acc acc;
        double shift(int64_t rw) const { return vel * (double)(rw - lastRow); }
        int pa(int64_t rw) const { return (int)std::lround(a + shift(rw)); }
        int pb(int64_t rw) const { return (int)std::lround(b + shift(rw)); }
    };
    // Tracks with this many rows are signals, and keep going where they
    // touch or cross another; shorter tracks there end.
    constexpr int64_t kSettled = 8;
    struct Run {
        int a, b;
    };
    struct Pair {
        int s, t, j;  // overlap (bins), track, run
    };
    std::vector<Track> tracks;
    // owner holds the track of each cell until the groups are known.
    if (owner) owner->assign((size_t)rows * (size_t)g.nfft, -1);
    auto own = [&](size_t track, int64_t rw, int k) {
        if (owner) (*owner)[(size_t)rw * (size_t)g.nfft + (size_t)k] = (int)track;
    };
    std::vector<int> active;
    std::vector<std::vector<int>> runTracks;
    std::vector<char> used;
    std::vector<Run> cur;
    std::vector<Pair> pairs;
    int64_t totalRuns = 0;
    for (int64_t rw = 0; rw < rows; ++rw) {
        const double* row = g.row(rw);
        cur.clear();
        for (int k = ka; k < kb;) {
            if (!(row[k] > thr)) {
                ++k;
                continue;
            }
            const int a = k;
            int b = k + 1, q = k + 1;
            while (q < kb && q - b <= gapB) {
                if (row[q] > thr) b = q + 1;
                ++q;
            }
            cur.push_back({a, b});
            k = q;
        }
        totalRuns += (int64_t)cur.size();
        if (totalRuns > p.maxRuns) return DetectGroupStatus::TooManyCells;
        active.erase(std::remove_if(active.begin(), active.end(),
                                    [&](int t) { return tracks[(size_t)t].lastRow < rw - 1 - gapR; }),
                     active.end());
        std::sort(active.begin(), active.end(),
                  [&](int x, int y) { return tracks[(size_t)x].pa(rw) < tracks[(size_t)y].pa(rw); });
        pairs.clear();
        size_t jp = 0;
        for (int t : active) {
            const Track& tr = tracks[(size_t)t];
            const int ta = tr.pa(rw), tb = tr.pb(rw);
            while (jp < cur.size() && cur[jp].b + gapB <= ta) ++jp;
            for (size_t j = jp; j < cur.size() && cur[j].a < tb + gapB; ++j)
                pairs.push_back({std::min(tb, cur[j].b) - std::max(ta, cur[j].a) + gapB, t, (int)j});
        }
        std::sort(pairs.begin(), pairs.end(), [](const Pair& x, const Pair& y) { return x.s != y.s ? x.s > y.s : x.t < y.t; });
        // Each track continues into the run it overlaps most.
        runTracks.assign(cur.size(), {});
        for (const Pair& pp : pairs)
            if (!used[(size_t)pp.t]) {
                used[(size_t)pp.t] = 1;
                runTracks[(size_t)pp.j].push_back(pp.t);
            }
        for (int t : active) used[(size_t)t] = 0;
        for (size_t j = 0; j < cur.size(); ++j) {
            std::vector<int>& ts = runTracks[j];
            // Where tracks meet: the settled ones continue (all of them), or
            // else the one that overlaps most (they are in that order).
            if (ts.size() > 1) {
                std::vector<int> settled;
                for (int t : ts)
                    if (tracks[(size_t)t].rowsOn >= kSettled) settled.push_back(t);
                if (settled.size() > 1) ts.swap(settled);
                else ts.resize(1);
                if (settled.size() == 1) ts[0] = settled[0];
            }
            if (ts.empty()) {
                ts.push_back((int)tracks.size());
                Track nt;
                nt.lastRow = rw;
                nt.a = cur[j].a;
                nt.b = cur[j].b;
                tracks.push_back(std::move(nt));
                active.push_back(ts[0]);
                used.push_back(0);
            }
            if (ts.size() == 1) {
                const size_t ti = (size_t)ts[0];
                // A settled track whose run is suddenly much wider: another
                // signal that is not a track (it passes in a row or two)
                // touches it. The track keeps its band, and the cells out of
                // it start new tracks. When the run stays wide, the signal
                // got wider.
                {
                    Track& tr = tracks[ti];
                    const double sh = tr.shift(rw), pa = tr.a + sh, pb = tr.b + sh;
                    if (tr.rowsOn >= kSettled && cur[j].b - cur[j].a > 2 * (pb - pa) + 2 * gapB && ++tr.wide < 3) {
                        const int lo = std::max(cur[j].a, (int)std::lround(pa) - gapB);
                        const int hi = std::min(cur[j].b, (int)std::lround(pb) + gapB);
                        for (int k = lo; k < hi; ++k)
                            if (row[k] > thr) {
                                tr.acc.add(rw, k, row[k]);
                                own(ti, rw, k);
                            }
                        tr.a = pa;
                        tr.b = pb;
                        tr.lastRow = rw;
                        ++tr.rowsOn;
                        for (const Run& part : {Run{cur[j].a, lo}, Run{hi, cur[j].b}}) {
                            int f0 = INT32_MAX, f1 = -1;
                            for (int k = part.a; k < part.b; ++k)
                                if (row[k] > thr) {
                                    f0 = std::min(f0, k);
                                    f1 = k;
                                }
                            if (f1 < 0) continue;
                            Track nt;
                            nt.lastRow = rw;
                            nt.a = f0;
                            nt.b = f1 + 1;
                            nt.rowsOn = 1;
                            nt.split = (int)ti;
                            for (int k = f0; k <= f1; ++k)
                                if (row[k] > thr) {
                                    nt.acc.add(rw, k, row[k]);
                                    own(tracks.size(), rw, k);
                                }
                            active.push_back((int)tracks.size());
                            tracks.push_back(std::move(nt));
                            used.push_back(0);
                        }
                        continue;
                    }
                }
                Track& tr = tracks[ti];
                if (tr.wide >= 3 || cur[j].b - cur[j].a <= 2 * (tr.b - tr.a) + 2 * gapB) tr.wide = 0;
                if (tr.rowsOn > 0) {
                    const double moved = 0.5 * (cur[j].a + cur[j].b - tr.a - tr.b) / (double)(rw - tr.lastRow);
                    tr.vel = tr.rowsOn == 1 ? moved : 0.7 * tr.vel + 0.3 * moved;
                }
                tr.lastRow = rw;
                tr.a = cur[j].a;
                tr.b = cur[j].b;
                ++tr.rowsOn;
                for (int k = cur[j].a; k < cur[j].b; ++k)
                    if (row[k] > thr) {
                        tr.acc.add(rw, k, row[k]);
                        own(ti, rw, k);
                    }
                continue;
            }
            // Signals that touch or cross: each one goes on along its
            // predicted band, and each cell goes to the nearest band (inside
            // two bands, the nearest center).
            for (int k = cur[j].a; k < cur[j].b; ++k) {
                if (!(row[k] > thr)) continue;
                size_t best = 0;
                double bd = INFINITY;
                for (size_t i = 0; i < ts.size(); ++i) {
                    const Track& tr = tracks[(size_t)ts[i]];
                    const double pa = tr.a + tr.shift(rw), pb = tr.b + tr.shift(rw);
                    const double dist = k < pa ? pa - k : k >= pb ? k - pb + 1 : 0;
                    const double score = dist * 1e6 + std::abs(k - 0.5 * (pa + pb - 1));
                    if (score < bd) {
                        bd = score;
                        best = i;
                    }
                }
                tracks[(size_t)ts[best]].acc.add(rw, k, row[k]);
                own((size_t)ts[best], rw, k);
            }
            for (int t : ts) {
                Track& tr = tracks[(size_t)t];
                const double sh = tr.shift(rw);
                tr.a += sh;
                tr.b += sh;
                tr.lastRow = rw;
                ++tr.rowsOn;
            }
        }
        if ((rw & 255) == 0 && cancelled()) return DetectGroupStatus::Cancelled;
    }

    // Pass 2: a track that ends where another signal crosses it, and a track
    // that starts in the same band after the crossing, are one signal: the
    // band of the first is over the threshold in each row between them, and
    // they share at least half of the wider one's band.
    // The cells out of a settled track's band that do not go on for 3 rows
    // are a transient of that signal (a keying or phase step): not a signal.
    for (Track& tr : tracks)
        if (tr.split >= 0 && tr.rowsOn < 3) tr.acc = Acc();
    std::vector<size_t> parent(tracks.size());
    std::iota(parent.begin(), parent.end(), size_t(0));
    auto find = [&](size_t x) {
        while (parent[x] != x) x = parent[x] = parent[parent[x]];
        return x;
    };
    {
        std::vector<std::vector<int>> endsAt((size_t)rows);
        for (size_t t = 0; t < tracks.size(); ++t)
            if (tracks[t].acc.cells > 0) endsAt[(size_t)tracks[t].acc.r1].push_back((int)t);
        const int64_t maxGap = 256;
        for (size_t tb = 0; tb < tracks.size(); ++tb) {
            const Acc& B = tracks[tb].acc;
            if (B.cells == 0) continue;
            for (int64_t e = B.r0 - 2 - gapR; e >= std::max<int64_t>(0, B.r0 - maxGap); --e) {
                for (int ta : endsAt[(size_t)e]) {
                    const Acc& A = tracks[(size_t)ta].acc;
                    const int k0 = std::max(A.k0, B.k0), k1 = std::min(A.k1, B.k1);
                    if (k1 - k0 + 1 < 0.5 * std::max(A.k1 - A.k0 + 1, B.k1 - B.k0 + 1)) continue;
                    if (find((size_t)ta) == find(tb)) continue;
                    bool hidden = true;
                    for (int64_t rr = A.r1 + 1; rr < B.r0 && hidden; ++rr) {
                        const double* row = g.row(rr);
                        int on = 0;
                        for (int k = k0; k <= k1; ++k) on += row[k] > thr;
                        hidden = 2 * on >= k1 - k0 + 1;
                    }
                    if (hidden) {
                        const size_t x = find((size_t)ta), y = find(tb);
                        parent[std::max(x, y)] = std::min(x, y);
                    }
                }
            }
        }
    }
    std::vector<int64_t> slot(tracks.size(), -1);
    std::vector<Acc>& acc = out;
    acc.clear();
    for (size_t t = 0; t < tracks.size(); ++t) {
        const size_t root = find(t);
        if (slot[root] < 0) {
            slot[root] = (int64_t)acc.size();
            acc.emplace_back();
        }
        acc[(size_t)slot[root]].merge(tracks[t].acc);
    }

    std::vector<int> into(acc.size());  // the group that has the cells of each group after pass 3
    std::iota(into.begin(), into.end(), 0);

    // Pass 3: a weak part that flickers inside a strong signal (the side lobes
    // at its edges) is part of it: a group inside the time and band of one
    // that is 20 dB stronger and that is on in those bins in 5 % of its rows
    // or more. (A chirp is on in each bin of its box in a few rows only: it
    // takes nothing.)
    {
        std::vector<size_t> ord;
        for (size_t i = 0; i < acc.size(); ++i)
            if (acc[i].cells > 0) ord.push_back(i);
        auto pw = [&](const Acc& a) { return a.sum / (double)(a.r1 - a.r0 + 1); };
        std::sort(ord.begin(), ord.end(), [&](size_t x, size_t y) { return pw(acc[x]) > pw(acc[y]); });
        if (ord.size() <= 5000) {
            std::vector<int> b0(acc.size()), b1(acc.size());
            for (size_t i : ord) acc[i].band(b0[i], b1[i]);
            for (size_t ii = ord.size(); ii-- > 1;) {
                const size_t in = ord[ii];
                Acc& a = acc[in];
                for (size_t oo = 0; oo < ii; ++oo) {
                    const size_t ou = ord[oo];
                    Acc& o = acc[ou];
                    if (o.cells == 0 || pw(a) * 100 > pw(o)) continue;
                    if (a.r0 < o.r0 || a.r1 > o.r1 || a.k0 < b0[ou] || a.k1 > b1[ou]) continue;
                    double fill = 0;
                    for (int k = a.k0; k <= a.k1; ++k) fill += o.occ[(size_t)(k - o.k0)];
                    if (fill < 0.05 * (double)(a.k1 - a.k0 + 1) * (double)(o.r1 - o.r0 + 1)) continue;
                    o.merge(a);
                    a = Acc();
                    into[in] = (int)ou;
                    break;
                }
            }
        }
    }
    if (owner) {
        std::vector<int> groupOf(tracks.size(), -1);
        for (size_t t = 0; t < tracks.size(); ++t) {
            // A transient does not count in the measurements, but its cells are
            // of the signal that it comes from.
            size_t u = t;
            while (tracks[u].acc.cells == 0 && tracks[u].split >= 0) u = (size_t)tracks[u].split;
            int i = (int)slot[find(u)];
            while (into[(size_t)i] != i) i = into[(size_t)i];
            groupOf[t] = i;
        }
        for (int& o : *owner)
            if (o >= 0) o = groupOf[(size_t)o];
    }
    return DetectGroupStatus::Ok;
}

// --------------------------------------------------------------------------
// The measurements
// --------------------------------------------------------------------------
void detectMeasure(const std::vector<DetectGroup>& groups, int nfft, const DetectScale& s, const DetectParams& p,
                   std::vector<Detection>& out, bool& truncated) {
    auto binLo = [&](int k) { return s.center + (k - nfft / 2 - 0.5) * s.binHz; };
    out.clear();
    truncated = false;
    for (const DetectGroup& a : groups) {
        if (a.cells < 2) continue;  // one cell: most likely the noise
        Detection d;
        int bk0 = 0, bk1 = 0;
        a.band(bk0, bk1);
        d.t0 = s.rowTime(a.r0);
        d.t1 = s.rowTime(a.r1 + 1);
        d.fLo = binLo(bk0);
        d.fHi = binLo(bk1 + 1);
        if (d.bw() < p.minBwHz || d.duration() < p.minDurS) continue;
        d.fCenter = s.center + (a.sumK / a.sum - nfft / 2) * s.binHz;
        d.powerDb = dB(a.sum / (double)(a.r1 - a.r0 + 1) / s.enbw);
        d.peakDb = dB(a.peak);
        d.snrDb = dB(a.sum / (double)a.cells / s.noiseLin);
        d.cells = a.cells;
        d.group = (int)(&a - groups.data());
        out.push_back(d);
    }
    std::sort(out.begin(), out.end(), [](const Detection& x, const Detection& y) {
        return x.t0 != y.t0 ? x.t0 < y.t0 : x.fLo < y.fLo;
    });
    const size_t maxS = (size_t)std::clamp(p.maxSignals, 1, 10'000'000);
    if (out.size() > maxS) {
        out.resize(maxS);
        truncated = true;
    }
}

// --------------------------------------------------------------------------
// The picture
// --------------------------------------------------------------------------
void detectImage(const DetectGrid& g, DetectRes& d) {
    const int64_t rows = g.rows;
    const int nfft = g.nfft;
    d.imgW = (int)std::min<int64_t>(rows, 2048);
    d.imgH = std::min(nfft, 1024);
    d.img.assign((size_t)d.imgW * d.imgH, -200.f);
    parallelFor(d.imgW, [&](int b, int e) {
        std::vector<double> mx((size_t)d.imgH);
        for (int x = b; x < e; ++x) {
            std::fill(mx.begin(), mx.end(), 0.0);
            const int64_t ra = (int64_t)x * rows / d.imgW, re = std::max(ra + 1, (int64_t)(x + 1) * rows / d.imgW);
            for (int64_t rw = ra; rw < re; ++rw) {
                const double* row = g.row(rw);
                for (int k = 0; k < nfft; ++k) {
                    double& m = mx[(size_t)((int64_t)k * d.imgH / nfft)];
                    m = std::max(m, row[k]);
                }
            }
            for (int yy = 0; yy < d.imgH; ++yy) d.img[(size_t)(d.imgH - 1 - yy) * d.imgW + x] = (float)dB(mx[yy]);
        }
    }, 8);
}

// --------------------------------------------------------------------------
// One signal as the region of another kind
// --------------------------------------------------------------------------
AnaRegion detectRegion(const AnaRegion& g, const DetectRes& d, const Detection& u, AnaKind kind, int64_t lo, int64_t hi) {
    AnaRegion r = g;
    const bool ident = kind == AnaKind::Identify;
    const double m = kind == AnaKind::Pulses || ident ? std::max(0.1 * u.duration(), 2 * d.rowS) : 0;
    r.s0 = std::clamp<int64_t>(std::llround((u.t0 - m) * g.src.fs), lo, hi);
    r.s1 = std::clamp<int64_t>(std::llround((u.t1 + m) * g.src.fs), r.s0, hi);
    r.chanEnable = true;
    r.chanOffset = u.fCenter - g.src.fc;
    r.chanBw = std::min(std::max((ident ? 1.5 : 1.2) * u.bw(), d.rbwHz), g.src.fs);
    return r;
}

// --------------------------------------------------------------------------
// SigMF annotations
// --------------------------------------------------------------------------
std::vector<SigmfAnnotation> detectAnnotations(const std::vector<Detection>& sig, double fs) {
    std::vector<SigmfAnnotation> out;
    out.reserve(sig.size());
    for (size_t i = 0; i < sig.size(); ++i) {
        const Detection& d = sig[i];
        SigmfAnnotation a;
        a.start = std::max<int64_t>(0, std::llround(d.t0 * fs));
        a.count = std::max<int64_t>(1, std::llround(d.t1 * fs) - a.start);
        a.fLo = d.fLo;
        a.fHi = d.fHi;
        a.label = "signal " + std::to_string(i + 1);
        char c[160];
        snprintf(c, sizeof c, "center %.6f MHz, power %.1f dBFS, SNR %.1f dB", d.fCenter / 1e6, d.powerDb, d.snrDb);
        a.comment = c;
        out.push_back(std::move(a));
    }
    return out;
}
