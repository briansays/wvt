#include "io/recorder.h"

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cmath>
#include <complex>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <ctime>

#include "common/json.h"
#include "common/log.h"
#include "common/os.h"
#include "io/bluefile.h"

namespace {

double wallNow() {
    return std::chrono::duration<double>(std::chrono::system_clock::now().time_since_epoch()).count();
}

// ISO 8601 UTC with milliseconds, as SigMF core:datetime wants.
std::string isoTime(double t) {
    time_t s = (time_t)std::floor(t);
    int ms = std::min(999, (int)((t - (double)s) * 1000));
    struct tm tm{};
    os::utcTime(s, tm);
    char buf[64];
    snprintf(buf, sizeof buf, "%04d-%02d-%02dT%02d:%02d:%02d.%03dZ", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday,
             tm.tm_hour, tm.tm_min, tm.tm_sec, ms);
    return buf;
}

// "%.6f" without trailing zeros, keeping at least `keep` decimals.
std::string trimmed(double v, int keep) {
    char b[48];
    snprintf(b, sizeof b, "%.6f", v);
    std::string s = b;
    size_t dot = s.find('.');
    while (s.size() > dot + 1 + keep && s.back() == '0') s.pop_back();
    if (s.back() == '.') s.pop_back();
    return s;
}

const char* sigmfType(SampleFormat f) {
    switch (f) {
        case SampleFormat::CU8: return "cu8";
        case SampleFormat::CI8: return "ci8";
        case SampleFormat::CI16: return "ci16_le";
        case SampleFormat::CI32: return "ci32_le";
        case SampleFormat::CF64: return "cf64_le";
        default: return "cf32_le";
    }
}

const char* rawExt(SampleFormat f) {
    switch (f) {
        case SampleFormat::CU8: return ".cu8";
        case SampleFormat::CI8: return ".cs8";
        case SampleFormat::CI16: return ".cs16";
        case SampleFormat::CI32: return ".cs32";
        case SampleFormat::CF64: return ".cf64";
        default: return ".cf32";
    }
}

}  // namespace

const char* rawFileExt(SampleFormat f) { return rawExt(f); }

SampleFormat fileSampleFormat(FileContainer c, SampleFormat outFmt) {
    return c == FileContainer::Blue && outFmt == SampleFormat::CU8 ? SampleFormat::CI8 : outFmt;
}

std::string outputDataPath(const std::string& base, FileContainer c, SampleFormat outFmt) {
    switch (c) {
        case FileContainer::SigMF: return base + ".sigmf-data";
        case FileContainer::Blue: return base + ".tmp";
        default: return base + rawExt(outFmt);
    }
}

std::string outputMetaPath(const std::string& base, FileContainer c) {
    return c == FileContainer::SigMF ? base + ".sigmf-meta" : "";
}

int64_t outputOverheadBytes(FileContainer c) { return c == FileContainer::Blue ? 2 * (int64_t)blue::kHeaderBytes : 0; }


std::string expandHome(const std::string& path) {
    // "~/x"; on Windows also "~\x". The home folder is $HOME, else (Windows)
    // %USERPROFILE%.
    if (path == "~" || (path.size() >= 2 && path[0] == '~' && os::isSep(path[1]))) {
        const std::string home = os::homeDir();
        if (!home.empty()) return home + path.substr(1);
    }
    return path;
}

bool Recorder::start(std::shared_ptr<SampleRing> ring, const RecordSource& src, const RecordConfig& cfg,
                     std::string& err) {
    stop();
    ring_ = std::move(ring);
    src_ = src;
    cfg_ = cfg;
    const bool sigmf = cfg.container == FileContainer::SigMF, isBlue = cfg.container == FileContainer::Blue;
    const SampleFormat outFmt = fileSampleFormat(cfg.container, cfg.cf32 ? SampleFormat::CF32 : src.fmt);
    outFmt_ = outFmt;
    toCi8_ = !cfg.cf32 && outFmt != src.fmt;
    outBps_ = formatBytesPerSample(outFmt);
    if (isBlue && cfg.blue.framed && (cfg.blue.frame < 1 || cfg.blue.frame > BlueOptions::kMaxFrame)) {
        err = "BLUE type 2000: the frame size must be 1 to " + std::to_string(BlueOptions::kMaxFrame) + " samples";
        return false;
    }

    // From here on the producer keeps the samples from start_ (they can be
    // older than now). The gate closes again when the start fails.
    const int64_t written = ring_->written();
    start_ = src.startAt < 0 ? written : std::clamp(src.startAt, std::max<int64_t>(0, written - ring_->capacity() / 2), written);
    const double before = src.rate > 0 ? (double)(written - start_) / src.rate : 0;  // s
    ring_->openGate(start_);
    gapCursor_ = src.startAt < 0 ? ring_->gapCount() : 0;  // handleGaps leaves out the ones before start_
    struct GateGuard {
        SampleRing* ring;
        ~GateGuard() {
            if (ring) ring->closeGate();
        }
    } gate{ring_.get()};

    // <prefix>_YYYYMMDD_HHMMSS_<fc>MHz_<rate>MSps  (the name wvt's guessMeta parses)
    startWall_ = wallNow();
    time_t now = (time_t)startWall_;
    struct tm tm{};
    os::utcTime(now, tm);
    char stamp[32];
    strftime(stamp, sizeof stamp, "%Y%m%d_%H%M%S", &tm);
    std::string rate = src.rate >= 1e6 ? trimmed(src.rate / 1e6, 0) + "MSps" : trimmed(src.rate / 1e3, 0) + "kSps";
    std::string prefix = expandHome(cfg.prefix.empty() ? "wvt" : cfg.prefix);
    std::string base = cfg.exactPath.empty() ? prefix + "_" + stamp + "_" + trimmed(src.fc / 1e6, 3) + "MHz_" + rate
                                             : expandHome(cfg.exactPath);
    if (const std::string dir = os::dirPart(base); !dir.empty() && !makeDirs(dir, err)) {
        LOG_DEBUG("record", "start failed: %s", err.c_str());
        return false;
    }

    const std::string dataPath = outputDataPath(base, cfg.container, outFmt);
    fd_ = os::createNew(dataPath);
    if (fd_ < 0) {
        err = "cannot create '" + dataPath + "': " + errnoText(errno);
        LOG_DEBUG("record", "start failed: %s", err.c_str());
        return false;
    }
    // Claim the metadata name too: writeMeta() renames over it, which would
    // replace a .sigmf-meta left from an older recording (issue #47).
    if (sigmf) {
        const std::string metaPath = base + ".sigmf-meta";
        const int mfd = os::createNew(metaPath);
        if (mfd < 0) {
            err = "cannot create '" + metaPath + "': " + errnoText(errno);
            LOG_DEBUG("record", "start failed: %s", err.c_str());
            os::closeFd(fd_);
            fd_ = -1;
            os::removeFile(dataPath);
            return false;
        }
        os::closeFd(mfd);
    }
    {
        std::lock_guard<std::mutex> lk(m_);
        dataPath_ = dataPath;
        metaPath_ = sigmf ? base + ".sigmf-meta" : "";
        stopReason_.clear();
        failed_ = false;
        captures_ = {{0, src.fc, cfg.startTime < 0 ? "" : isoTime(cfg.startTime > 0 ? cfg.startTime : startWall_ - before)}};
        annotations_.clear();
        extraAnnotations_ = 0;
        metaDirty_ = false;
        samples_ = dropped_ = 0;
        bytes_ = 0;
        retunes_ = 0;
    }
    startTime_ = cfg.startTime < 0 ? -1 : cfg.startTime > 0 ? cfg.startTime : startWall_ - before;
    // BLUE: 512 bytes for the header first, so the samples start after it
    // (writeBlueHeader writes in place and does not move the file position).
    if (isBlue && (!os::writeAll(fd_, std::vector<uint8_t>(blue::kHeaderBytes, 0).data(), blue::kHeaderBytes) ||
                   !writeBlueHeader(false, err))) {
        if (err.empty()) err = "cannot write '" + dataPath + "': " + errnoText(errno);
        LOG_DEBUG("record", "start failed: %s", err.c_str());
        os::closeFd(fd_);
        fd_ = -1;
        os::removeFile(dataPath);
        return false;
    }
    if (sigmf && !writeMeta(err)) {
        LOG_DEBUG("record", "start failed: %s", err.c_str());
        os::closeFd(fd_);
        fd_ = -1;
        os::removeFile(dataPath);
        os::removeFile(base + ".sigmf-meta");
        return false;
    }

    int64_t lim = 0;
    if (cfg.maxSeconds > 0) lim = (int64_t)std::llround(cfg.maxSeconds * src.rate);
    if (cfg.maxBytes > 0) {
        int64_t b = (int64_t)(cfg.maxBytes / outBps_);
        lim = lim > 0 ? std::min(lim, b) : b;
    }
    maxSamples_ = lim;
    if (toCi8_) LOG_INFO("record", "BLUE has no cu8 format: the samples are written as ci8 (CB), minus 128");
    LOG_INFO("record", "record start: %s%s, %s%s%s, %s", containerLabel(cfg.container),
             isBlue ? (cfg.blue.framed ? (" type 2000, " + std::to_string(cfg.blue.frame) + "-sample frames").c_str() : " type 1000") : "",
             formatName(outFmt),
             cfg.maxSeconds > 0 ? (", stop after " + trimmed(cfg.maxSeconds, 3) + " s").c_str() : "",
             cfg.maxBytes > 0 ? (", stop after " + trimmed(cfg.maxBytes, 0) + " B").c_str() : "", dataPath.c_str());

    pos_ = start_;
    gate.ring = nullptr;
    stopReq_ = false;
    active_ = true;
    th_ = std::thread([this] { run(); });
    return true;
}

void Recorder::stop() {
    if (th_.joinable()) {
        stopAt_ = ring_->written();
        stopReq_ = true;
        th_.join();
    }
}

void Recorder::noteRetune(double fc) {
    if (active_ && cfg_.container == FileContainer::Blue) {
        std::lock_guard<std::mutex> lk(m_);
        if (retunes_++ == 0)
            LOG_WARN("record", "retune to %.0f Hz: a BLUE file keeps only its first frequency (retunes are counted in WVT_RETUNES)", fc);
        return;
    }
    if (!active_ || !sigmf()) return;
    std::lock_guard<std::mutex> lk(m_);
    // Approximate: the retune takes effect a few USB buffers after this point.
    int64_t at = std::max<int64_t>(0, ring_->written() - start_);
    if (!captures_.empty() && captures_.back().start >= at) captures_.pop_back();
    captures_.push_back({at, fc, isoTime(wallNow())});
    metaDirty_ = true;
    LOG_DEBUG("record", "retune to %.0f Hz at sample %lld: new capture segment", fc, (long long)at);
}

void Recorder::annotate(int64_t at, int64_t count, const std::string& label) {
    if (!active_ || !sigmf()) return;
    std::lock_guard<std::mutex> lk(m_);
    if (at < start_ || ++extraAnnotations_ > kMaxAnnotations) return;
    annotations_.push_back({at - start_, "", count, label});
    metaDirty_ = true;
}

Recorder::Status Recorder::status() const {
    std::lock_guard<std::mutex> lk(m_);
    Status s;
    s.active = active_;
    s.dataPath = dataPath_;
    s.metaPath = metaPath_;
    s.stopReason = stopReason_;
    s.failed = failed_;
    s.samples = samples_;
    s.bytes = bytes_;
    s.seconds = src_.rate > 0 ? samples_ / src_.rate : 0;
    s.dropped = dropped_;
    s.gaps = (int)annotations_.size() - std::min(extraAnnotations_, kMaxAnnotations);
    if (active_ && ring_) s.ringFill = (float)(ring_->written() - (start_ + samples_)) / (float)ring_->capacity();
    return s;
}

void Recorder::handleGaps(bool all) {
    auto gaps = ring_->takeGaps(gapCursor_, all);
    if (gaps.empty()) return;
    std::lock_guard<std::mutex> lk(m_);
    for (const auto& g : gaps) {
        if (g.at < start_) continue;
        int64_t at = g.at - start_;
        if (maxSamples_ > 0 && at >= maxSamples_) continue;
        std::string c = g.lost >= 0 ? std::to_string(g.lost) + " samples dropped: " + g.why
                                    : "samples dropped (count unknown): " + g.why;
        annotations_.push_back({at, c, 0, {}});
        if (++gapsLogged_ <= kMaxGapLogs)
            LOG_DEBUG("record", "gap at sample %lld: %s%s", (long long)at, c.c_str(),
                      gapsLogged_ == kMaxGapLogs ? " (further gaps are not logged one by one)" : "");
        if (g.lost > 0) dropped_ += g.lost;
        metaDirty_ = true;
    }
}

void Recorder::run() {
    using clock = std::chrono::steady_clock;
    const int bps = ring_->bytesPerSample();
    const int64_t chunk = std::max<int64_t>(4096, (4 << 20) / bps);
    std::vector<uint8_t> raw((size_t)chunk * bps);
    std::vector<std::complex<float>> fl(cfg_.cf32 ? chunk : 0);
    const bool isBlue = cfg_.container == FileContainer::Blue;
    FormatParams fp;
    fp.fmt = src_.fmt;
    auto lastMeta = clock::now();
    std::string reason, err;
    bool failed = false, metaWarned = false;
    float maxFill = 0;
    gapsLogged_ = 0;

    for (;;) {
        const bool stopping = stopReq_;
        int64_t end = ring_->written();
        if (stopping) end = std::min(end, stopAt_.load());
        if (maxSamples_ > 0) end = std::min(end, start_ + maxSamples_);
        const int64_t n = std::min(end - pos_, chunk);
        if (n <= 0) {
            if (maxSamples_ > 0 && pos_ >= start_ + maxSamples_) {
                reason = "limit reached";
                break;
            }
            if (stopping) {
                reason = "stopped";
                break;
            }
            handleGaps(false);
            std::this_thread::sleep_for(std::chrono::milliseconds(5));
        } else {
            if (!ring_->read(pos_, n, raw.data())) {
                reason = "internal error: samples overwritten before they were written to disk";
                failed = true;
                break;
            }
            bool ok;
            if (cfg_.cf32) {
                decodeSamples(fp, raw.data(), n, fl.data());
                ok = os::writeAll(fd_, fl.data(), (size_t)n * sizeof(std::complex<float>));
            } else {
                if (toCi8_)  // cu8 -> ci8: x - 128
                    for (size_t i = 0; i < (size_t)n * bps; ++i) raw[i] ^= 0x80;
                ok = os::writeAll(fd_, raw.data(), (size_t)n * bps);
            }
            if (!ok) {
                reason = std::string("write failed: ") + errnoText(errno);
                failed = true;
                break;
            }
            maxFill = std::max(maxFill, (float)(ring_->written() - pos_) / (float)ring_->capacity());
            pos_ += n;
            ring_->advanceGate(pos_);
            {
                std::lock_guard<std::mutex> lk(m_);
                samples_ = pos_ - start_;
                bytes_ = (uint64_t)samples_ * outBps_;
            }
            handleGaps(false);
        }
        bool dirty;
        {
            std::lock_guard<std::mutex> lk(m_);
            dirty = metaDirty_;
        }
        // BLUE: the header's data_size about once a second, so a file cut short still opens.
        if (isBlue && clock::now() - lastMeta > std::chrono::seconds(1)) {
            if (!writeBlueHeader(false, err) && !metaWarned) {
                LOG_WARN("record", "BLUE header update failed (retrying): %s", err.c_str());
                metaWarned = true;
            }
            lastMeta = clock::now();
        }
        if (sigmf() && dirty && clock::now() - lastMeta > std::chrono::seconds(2)) {
            if (!writeMeta(err) && !metaWarned) {
                LOG_WARN("record", "metadata update failed (retrying): %s", err.c_str());
                metaWarned = true;
            }
            lastMeta = clock::now();
        }
    }

    ring_->closeGate();
    handleGaps(true);
    if (isBlue && !failed && !writeBlueHeader(true, err)) {
        reason = err;
        failed = true;
    }
    if (os::closeFd(fd_) != 0 && !failed) {
        reason = std::string("close failed: ") + errnoText(errno);
        failed = true;
    }
    fd_ = -1;
    if (sigmf() && !writeMeta(err) && !failed) {
        reason = err;
        failed = true;
    }
    {
        std::lock_guard<std::mutex> lk(m_);
        stopReason_ = reason;
        failed_ = failed;
        const double secs = src_.rate > 0 ? samples_ / src_.rate : 0;
        const int gaps = (int)annotations_.size() - std::min(extraAnnotations_, kMaxAnnotations);
        LOG_INFO("record", "recording %s%s: %s, %.3f s, %llu bytes, %d gaps, %lld samples lost", failed ? "failed: " : "",
                 reason.c_str(), dataPath_.c_str(), secs, (unsigned long long)bytes_, gaps, (long long)dropped_);
    }
    LOG_DEBUG("record", "writer lag high-water mark: %.1f%% of the ring", maxFill * 100);
    active_ = false;
}

bool Recorder::writeMeta(std::string& err) {
    std::string j, metaPath;
    {
        std::lock_guard<std::mutex> lk(m_);
        metaPath = metaPath_;
        j += "{\n  \"global\": {\n";
        j += "    \"core:datatype\": \"" + std::string(sigmfType(cfg_.cf32 ? SampleFormat::CF32 : src_.fmt)) + "\",\n";
        j += "    \"core:sample_rate\": " + jsonNumber(src_.rate) + ",\n";
        j += "    \"core:version\": \"1.0.0\",\n";
        j += "    \"core:recorder\": \"wvt\",\n";
        if (!src_.hw.empty()) j += "    \"core:hw\": " + jsonQuote(src_.hw) + ",\n";
        if (!cfg_.description.empty()) j += "    \"core:description\": " + jsonQuote(cfg_.description) + ",\n";
        if (!cfg_.extraGlobal.empty()) j += "    " + cfg_.extraGlobal + ",\n";
        j += "    \"core:num_channels\": 1\n  },\n  \"captures\": [";
        for (size_t i = 0; i < captures_.size(); ++i) {
            const auto& c = captures_[i];
            j += std::string(i ? "," : "") + "\n    {\"core:sample_start\": " + std::to_string(c.start) +
                 ", \"core:frequency\": " + jsonNumber(c.fc);
            if (!c.datetime.empty()) j += ", \"core:datetime\": " + jsonQuote(c.datetime);
            j += '}';
        }
        j += "\n  ],\n  \"annotations\": [";
        // SigMF wants annotations ordered by sample_start.
        std::stable_sort(annotations_.begin(), annotations_.end(),
                         [](const Annotation& a, const Annotation& b) { return a.start < b.start; });
        for (size_t i = 0; i < annotations_.size(); ++i) {
            const auto& a = annotations_[i];
            j += std::string(i ? "," : "") + "\n    {\"core:sample_start\": " + std::to_string(a.start);
            if (a.count > 0) j += ", \"core:sample_count\": " + std::to_string(a.count);
            if (!a.label.empty()) j += ", \"core:label\": " + jsonQuote(a.label);
            if (!a.comment.empty()) j += ", \"core:comment\": " + jsonQuote(a.comment);
            j += '}';
        }
        j += annotations_.empty() ? "]\n}\n" : "\n  ]\n}\n";
        metaDirty_ = false;
    }
    // Write to a temporary file and rename, so the metadata is never half-written.
    std::string tmp = metaPath + ".tmp";
    FILE* f = os::openFile(tmp, "wb");
    if (!f) {
        err = "cannot write '" + tmp + "': " + errnoText(errno);
        return false;
    }
    bool ok = fwrite(j.data(), 1, j.size(), f) == j.size();
    ok = (fclose(f) == 0) && ok;
    // os::replaceFile: Windows rename() fails when metaPath exists.
    if (!ok || !os::replaceFile(tmp, metaPath)) {
        err = "cannot write '" + metaPath + "': " + errnoText(errno);
        os::removeFile(tmp);
        return false;
    }
    return true;
}

bool Recorder::writeBlueHeader(bool final, std::string& err) {
    blue::Header h;
    std::vector<blue::Keyword> keys;
    int64_t samples;
    {
        std::lock_guard<std::mutex> lk(m_);
        samples = samples_;
        if (final) {
            const int gaps = (int)annotations_.size() - std::min(extraAnnotations_, kMaxAnnotations);
            keys.push_back(blue::numberKeyword("RF_FREQ", src_.fc));
            keys.push_back(blue::textKeyword("RECORDER", "wvt"));
            if (!src_.hw.empty()) keys.push_back(blue::textKeyword("HW", src_.hw));
            if (!cfg_.description.empty()) keys.push_back(blue::textKeyword("DESCRIPTION", cfg_.description));
            if (!cfg_.extraGlobal.empty()) keys.push_back(blue::textKeyword("WVT_META", "{" + cfg_.extraGlobal + "}"));
            if (toCi8_) keys.push_back(blue::textKeyword("WVT_SOURCE_FORMAT", "cu8 (written as ci8: minus 128)"));
            keys.push_back(blue::numberKeyword("WVT_GAPS", gaps));
            keys.push_back(blue::numberKeyword("WVT_DROPPED", (double)dropped_));
            if (retunes_ > 0) keys.push_back(blue::numberKeyword("WVT_RETUNES", retunes_));
        }
    }
    const uint64_t dataBytes = (uint64_t)samples * (uint64_t)outBps_;
    h.type = cfg_.blue.type();
    blue::formatCode(outFmt_, h.format);
    h.dataStart = (double)blue::kHeaderBytes;
    h.dataSize = (double)dataBytes;
    h.timecode = startTime_ >= 0 ? startTime_ - blue::kEpoch1950 : 0;
    h.xstart = 0;
    h.xdelta = src_.rate > 0 ? 1 / src_.rate : 0;
    h.xunits = blue::kUnitsTime;
    if (cfg_.blue.framed) {
        h.subsize = cfg_.blue.frame;
        h.ydelta = cfg_.blue.frame * h.xdelta;
        h.yunits = blue::kUnitsTime;
    }
    if (final) {
        // The extended header goes after the samples, at the next 512-byte block.
        const uint64_t end = blue::kHeaderBytes + dataBytes;
        const uint64_t at = (end + blue::kHeaderBytes - 1) / blue::kHeaderBytes * blue::kHeaderBytes;
        std::vector<uint8_t> ext(at - end, 0);
        const std::vector<uint8_t> k = blue::serializeKeywords(keys);
        ext.insert(ext.end(), k.begin(), k.end());
        if (at / blue::kHeaderBytes > INT32_MAX) {
            LOG_WARN("record", "BLUE: the file is too large for an extended header; the keywords are not written");
        } else if (!os::writeAt(fd_, end, ext.data(), ext.size())) {
            err = "cannot write the BLUE keywords to '" + dataPath_ + "': " + errnoText(errno);
            return false;
        } else {
            h.extStart = (int32_t)(at / blue::kHeaderBytes);
            h.extSize = (int32_t)k.size();
        }
        if (cfg_.blue.framed && samples % cfg_.blue.frame)
            LOG_INFO("record", "BLUE type 2000: the last frame has %lld of %d samples", (long long)(samples % cfg_.blue.frame),
                     cfg_.blue.frame);
    }
    const std::vector<uint8_t> b = blue::serializeHeader(h);
    if (!os::writeAt(fd_, 0, b.data(), b.size())) {
        err = "cannot write the BLUE header of '" + dataPath_ + "': " + errnoText(errno);
        return false;
    }
    return true;
}
