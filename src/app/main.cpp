// wvt - IQ waveform visualization tool (X11; Win32 on Windows)
#include <algorithm>
#include <cctype>
#include <cerrno>
#include <cmath>
#include <climits>
#include <csignal>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <functional>
#include <map>
#include <sstream>
#include <string>
#include <thread>
#include <vector>

#include "app/app.h"
#include "dsp/analysis.h"
#include "dsp/detect.h"
#include "common/build_info.h"
#include "app/cli.h"
#include "app/config.h"
#include "dsp/extract.h"
#include "io/sigmf_annotate.h"
#include "gpu/gpu.h"
#include "imgui.h"
#include "imgui_internal.h"  // scaleImGuiWindows
#include "implot.h"
#include "common/log.h"
#include "common/os.h"
#include "common/paths.h"
#include "app/file_dialog.h"
#include "app/platform_window.h"
#include "common/ui_util.h"
#include "net/zmq_format.h"
#include "net/zmq_wire.h"

extern const unsigned char g_embedded_font[];
extern const size_t g_embedded_font_size;

static volatile sig_atomic_t g_interrupted = 0;

// Records and / or publishes (issue #96) from a device without a window.
// Prints progress once a second. With a recording, the run ends when the
// recording ends (--record-duration); publishing ends with it.
// The value that a bare --write-config gets: wvt.conf in the config folder.
static char kWriteConfigDefault[] = "\x01config-folder";

// With `sig` (--record-on-signal), each signal that starts makes a recording, and the
// run ends after sig->maxRecordings of them, or with Ctrl+C. The signals count in
// [sigLo, sigHi], Hz from the center frequency.
static int runHeadless(const StreamConfig& dev, const RecordConfig* rc, const PublishConfig* pub, LiveSignals* sig,
                       double sigLo, double sigHi) {
    LiveEngine live(nullptr);
    std::string err;
    const char* tag = rc ? "record" : "stream";
    if (!live.start(dev, err)) {
        LOG_ERROR(tag, "%s", err.c_str());
        return 1;
    }
    auto st = live.stats();
    logStatus(tag, "streaming from %s, %s at %s", st.description.c_str(), fmtSI(st.rate, "S/s", 6).c_str(),
            fmtSI(st.fc, "Hz", 9).c_str());
    if (!st.notes.empty()) LOG_WARN(tag, "%s", st.notes.c_str());
    if (pub && !live.startPublishing(*pub, err)) {
        LOG_ERROR("stream", "%s", err.c_str());
        return 1;
    }
    if (rc && !sig && !live.startRecording(*rc, err)) {
        LOG_ERROR("record", "%s", err.c_str());
        return 1;
    }
    os::catchInterrupt(g_interrupted, true);
    if (pub) {
        const auto ps = live.publisher().status();
        if (ps.tcp)
            logStatus("stream", "publishing on %s (TCP: subscribers connect here), format %s, stream ID %08x (Ctrl+C to stop)",
                      ps.address.c_str(), ps.format.c_str(), ps.streamId);
        else
            logStatus("stream", "publishing to %s, format %s, stream ID %08x, TTL %d (Ctrl+C to stop)", ps.address.c_str(),
                      ps.format.c_str(), ps.streamId, pub->ttl);
    }
    if (sig) {
        sig->arm();
        logStatus("record", "waiting for a signal (Ctrl+C to stop)");
    } else if (rc) {
        logStatus("record", "recording to %s (Ctrl+C to stop)", live.recorder().status().dataPath.c_str());
    }
    bool sigFailed = false;
    auto next = std::chrono::steady_clock::now();
    int tick = 0;
    while (!g_interrupted) {
        if (rc && !sig && !live.recorder().active()) break;
        if (pub && !live.publisher().active()) break;
        next += std::chrono::milliseconds(200);
        std::this_thread::sleep_until(next);
        if (!live.stats().error.empty()) break;
        if (sig) {
            LiveRows rows;
            live.takeRows(rows);
            const LiveEngine::Stats ls = live.stats();
            sig->addRows(rows, live, ls.rate);
            std::string msg;
            LiveSignals::Event ev = LiveSignals::Event::None;
            if (sig->update(ls.fc + sigLo, ls.fc + sigHi, 0)) ev = sig->poll(live, *rc, msg);
            if (ev != LiveSignals::Event::None) logProgressEnd();
            if (ev == LiveSignals::Event::Started) logStatus("record", "%s", msg.c_str());
            if (ev == LiveSignals::Event::Stopped || ev == LiveSignals::Event::Done) logStatus("record", "wrote %s", msg.c_str());
            if (ev == LiveSignals::Event::Failed) {
                LOG_ERROR("record", "recording failed: %s", msg.c_str());
                sigFailed = true;
            }
            if (ev == LiveSignals::Event::Failed || ev == LiveSignals::Event::Done) break;
        }
        if (++tick % 5 == 0) {
            std::string line;
            if (sig && !sig->recording()) {
                line = "waiting for a signal  " + std::to_string(sig->recordings()) + " recorded";
            } else if (rc) {
                auto rs = live.recorder().status();
                char b[160];
                snprintf(b, sizeof b, "%s  %s  buffer %.0f%%  gaps %d", fmtSI(rs.seconds, "s", 4).c_str(),
                        fmtSI((double)rs.bytes, "B", 4).c_str(), rs.ringFill * 100, rs.gaps);
                line += b;
            }
            if (pub) {
                auto ps = live.publisher().status();
                char b[160];
                snprintf(b, sizeof b, "%ssent %s  %s/s  skipped %s", rc ? "  |  " : "",
                        fmtSI((double)ps.samples, "S", 4).c_str(), fmtSI(ps.bytesPerSec, "B", 3).c_str(),
                        fmtSI((double)ps.skipped, "S", 3).c_str());
                if (ps.tcp) snprintf(b + strlen(b), sizeof b - strlen(b), "  subscribers %zu", ps.subscribers.size());
                line += b;
            }
            logProgress(tag, "%s   ", line.c_str());
        }
    }
    std::string devErr = live.stats().error;
    const bool cut = sig && sig->recording();  // Ctrl+C in a recording: it ends here
    if (rc) live.stopRecording();
    live.stopPublishing();
    live.stop();
    logProgressEnd();
    int failed = sigFailed;
    if (rc && (!sig || cut)) {
        auto rs = live.recorder().status();
        logStatus("record", "wrote %s (%s, %s%s)", rs.dataPath.c_str(), fmtSI(rs.seconds, "s", 5).c_str(),
                fmtSI((double)rs.bytes, "B", 4).c_str(),
                rs.gaps ? (", " + std::to_string(rs.gaps) + " gaps").c_str() : "");
        if (!rs.metaPath.empty()) logStatus("record", "metadata %s", rs.metaPath.c_str());
        if (rs.failed) {
            LOG_ERROR("record", "recording failed: %s", rs.stopReason.c_str());
            failed = 1;
        }
    }
    if (pub) {
        auto ps = live.publisher().status();
        logStatus("stream", "sent %lld samples in %lld messages %s %s%s", (long long)ps.samples,
                (long long)ps.messages, ps.tcp ? "on" : "to", ps.address.c_str(),
                ps.skipped ? (", skipped " + std::to_string(ps.skipped) + " (the network was too slow, or no subscriber was connected)").c_str() : "");
        if (!ps.error.empty()) failed = 1;  // the publisher logged why
    }
    if (!devErr.empty()) {
        LOG_ERROR(tag, "device error: %s", devErr.c_str());
        failed = 1;
    }
    return failed;
}

// Writes a generated waveform to a file and exits.
static int runGenFile(const WaveformParams& p, const FileGenConfig& c) {
    FileGenJob job;
    std::string err;
    if (!job.start(p, c, err)) {
        LOG_ERROR("siggen", "%s", err.c_str());
        return 1;
    }
    os::catchInterrupt(g_interrupted, false);
    while (job.status().active) {
        if (g_interrupted) job.cancel();
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
    }
    auto st = job.status();
    if (!st.error.empty()) {
        LOG_ERROR("siggen", "generation %s: %s", st.error.c_str(), st.rec.dataPath.c_str());
        return 1;
    }
    logStatus("siggen", "wrote %s (%s, %s)", st.rec.dataPath.c_str(), fmtSI(st.rec.seconds, "s", 5).c_str(),
            fmtSI((double)st.rec.bytes, "B", 4).c_str());
    if (!st.rec.metaPath.empty()) logStatus("siggen", "metadata %s", st.rec.metaPath.c_str());
    return 0;
}

// What --tx is about to send, for --tx-dry-run and the confirmation (issue #49).
static std::string txPlan(const WaveformParams& p, const TxConfig& c, double seconds) {
    char gain[32];
    snprintf(gain, sizeof gain, "%.2f dB", c.gain);
    std::string len = "until Ctrl+C";
    if (seconds > 0) len = fmtSI(seconds, "s", 6);
    else if (p.mode == GenMode::Chain && p.chainLoops > 0) len = std::to_string(p.chainLoops) + " chain passes";
    const bool skiq = c.driver == "skiq";
    const std::string ch = skiq ? std::string() : ", channel " + std::to_string(c.channel);
    const std::string first = skiq ? "the first Sidekiq found" : "the first USRP found";
    return "  signal     " + describeParams(p) + "\n" +
           "  frequency  " + fmtSI(c.fc + p.offset, "Hz", 9) + " (center " + fmtSI(c.fc, "Hz", 9) + ", band " +
           fmtSI(c.fc - c.rate / 2, "Hz", 9) + " to " + fmtSI(c.fc + c.rate / 2, "Hz", 9) + ")\n" +
           "  rate       " + fmtSI(c.rate, "S/s", 6) + "\n" +
           "  gain       " + gain + (skiq ? " above the most attenuation" : "") + "\n" +
           "  device     " + (c.args.empty() ? first : (skiq ? "Sidekiq " : "USRP ") + c.args) + ", " +
           (skiq ? "port " : "antenna ") + (c.antenna.empty() ? "default" : c.antenna) + ch + "\n" +
           "  duration   " + len + "\n" +
           "  limits     " + describeTxLimits(c.limits) + "\n";
}

// Checks the limits, then prints the plan and asks (issue #49): "yes" on a
// terminal, or --tx-confirm when stdin is not one. 0 = transmit, else the
// exit status.
static int confirmTx(const WaveformParams& p, const TxConfig& c, double seconds, bool dryRun, bool confirmed) {
    std::string err;
    if (!txGainAllowed(c.limits, c.gain, err) || !txFreqAllowed(c.limits, c.fc, c.rate, err)) {
        LOG_ERROR("tx", "%s", err.c_str());
        return 2;
    }
    printf("%s:\n%s", dryRun ? "--tx would transmit (dry run: no device is opened)" : "wvt is about to TRANSMIT",
           txPlan(p, c, seconds).c_str());
    fflush(stdout);
    if (dryRun || confirmed) return dryRun ? -1 : 0;
    if (!os::stdinIsTerminal()) {
        LOG_ERROR("tx", "stdin is not a terminal, so wvt cannot ask: add --tx-confirm to transmit from a script");
        return 2;
    }
    printf("Type yes to transmit: ");
    fflush(stdout);
    char line[64] = "";
    if (!fgets(line, sizeof line, stdin) || strcmp(line, "yes\n") != 0) {
        logStatus("tx", "not transmitting");
        return 1;
    }
    return 0;
}

// Transmits a generated waveform until Ctrl+C or the duration ends.
static int runTx(const WaveformParams& p, const TxConfig& cfg, double seconds) {
    sigGenBus().publish(p);
    TxEngine tx;
    std::string err;
    if (!tx.start(cfg, err)) {
        LOG_ERROR("tx", "%s", err.c_str());
        return 1;
    }
    os::catchInterrupt(g_interrupted, true);
    auto st = tx.stats();
    logStatus("tx", "TRANSMITTING %s at %s (center %s), %s, gain %.2f dB on %s (Ctrl+C stops)",
            describeParams(p).c_str(), fmtSI(st.fc + p.offset, "Hz", 9).c_str(), fmtSI(st.fc, "Hz", 9).c_str(),
            fmtSI(st.rate, "S/s", 6).c_str(), st.gain, st.description.c_str());
    const auto t0 = std::chrono::steady_clock::now();
    int tick = 0;
    while (!g_interrupted) {
        std::this_thread::sleep_for(std::chrono::milliseconds(200));
        st = tx.stats();
        if (!st.error.empty()) break;
        if (st.finished) {
            logProgressEnd();
            logStatus("tx", "the chain finished after %d passes", st.chainPasses);
            break;
        }
        const double el = std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count();
        if (seconds > 0 && el >= seconds) break;
        if (++tick % 5 == 0)
            logProgress("tx", "TX %s  sent %s  underflows %lld   ", fmtSI(el, "s", 4).c_str(),
                    fmtSI((double)st.tx.sent, "S", 4).c_str(), (long long)st.tx.underflows);
    }
    tx.stop();
    logProgressEnd();
    logStatus("tx", "transmitter stopped (sent %s, underflows %lld, lost packets %lld)",
            fmtSI((double)st.tx.sent, "S", 4).c_str(), (long long)st.tx.underflows, (long long)st.tx.seqErrors);
    if (!st.error.empty()) LOG_ERROR("tx", "transmit error: %s", st.error.c_str());
    return st.error.empty() ? 0 : 1;
}

static bool parseAudioMode(const std::string& v, int& mode) {
    for (int i = 0; i < (int)AudioMode::Count; ++i) {
        std::string n = audioModeName((AudioMode)i);
        for (auto& c : n) c = (char)tolower(c);
        if (v == n) {
            mode = i;
            return true;
        }
    }
    return false;
}

// Demodulates a file (or its --segment, or the --view range inside it) to a
// WAV file and exits.
static int runAudioExport(const std::string& path, const CliOverrides& ov, bool haveView, double t0, double t1,
                          double seg0, double seg1, const AudioParams& ap, const std::string& out) {
    FileMetaGuess g = guessMeta(path);
    std::string err;
    if (!ov.haveFmt && !metaReadable(g, err)) {
        LOG_ERROR("audio", "%s; -f FMT reads it anyway", err.c_str());
        return 1;
    }
    auto f = IqFile::open(g.dataPath, err);
    if (!f) {
        LOG_ERROR("audio", "%s", err.c_str());
        return 1;
    }
    Source src;
    src.file = f;
    applyMeta(g, src.fp);
    if (g.haveRate) src.fs = g.rate;
    if (g.haveFc) src.fc = g.fc;
    if (ov.haveFmt) { src.fp.fmt = ov.fmt; src.fp.bigEndian = ov.bigEndian; }
    if (ov.haveRate) src.fs = ov.rate;
    if (ov.haveFc) src.fc = ov.fc;
    if (ov.header >= 0) src.fp.headerBytes = ov.header;
    src.fp.swapIQ = ov.swapIQ;
    if (!g.haveRate && !ov.haveRate) LOG_WARN("audio", "sample rate unknown, assuming %s (use -r)", fmtSI(src.fs, "S/s", 4).c_str());
    const int64_t n = f->numSamples(src.fp);
    SegmentRange seg = segmentRange(seg0, seg1, src.fs, n);
    if (!seg.err.empty()) {
        LOG_ERROR("audio", "%s", seg.err.c_str());
        return 2;
    }
    if (!seg.warn.empty()) LOG_WARN("audio", "%s", seg.warn.c_str());
    if (!seg.whole(n))
        LOG_INFO("audio", "segment %s to %s", fmtSI(seg.s0 / src.fs, "s", 6).c_str(), fmtSI(seg.s1 / src.fs, "s", 6).c_str());
    WavExportConfig c;
    c.src = src;
    c.s0 = haveView ? std::clamp<int64_t>((int64_t)std::llround(t0 * src.fs), seg.s0, seg.s1) : seg.s0;
    c.s1 = haveView ? std::clamp<int64_t>((int64_t)std::llround(t1 * src.fs), seg.s0, seg.s1) : seg.s1;
    c.params = ap;
    c.path = expandHome(out);
    WavExportJob job;
    if (!job.start(c, err)) {
        LOG_ERROR("audio", "%s", err.c_str());
        return 1;
    }
    os::catchInterrupt(g_interrupted, false);
    while (job.status().active) {
        if (g_interrupted) job.cancel();
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
    }
    auto st = job.status();
    if (!st.error.empty()) {
        LOG_ERROR("audio", "audio export %s: %s", st.error.c_str(), st.path.c_str());
        return 1;
    }
    logStatus("audio", "wrote %s (%s %s at %s, %s)", st.path.c_str(), audioModeName((AudioMode)ap.mode),
            fmtSI(ap.bw, "Hz", 4).c_str(), fmtSI(src.fc + ap.offset, "Hz", 9).c_str(), fmtSI(st.seconds, "s", 5).c_str());
    return 0;
}

// Exports a time range (and band) of a file to a new file (issue #18).
// --analyze KIND --analyze-out F (issue #111): one analysis of the file, as
// text, without a window. The region is --view (else the segment), through
// --chan when it is given.
static int runAnalyze(const std::string& path, const CliOverrides& ov, double seg0, double seg1, bool haveView, double t0,
                      double t1, bool haveChan, double chanOff, double chanBw, AnaKind kind, const std::string& opts,
                      const std::string& out, bool json, bool annotate, GpuMode gpuMode, int gpuDevice) {
    FileMetaGuess g = guessMeta(path);
    const std::string meta = annotate ? sigmfMetaPath(g.dataPath) : std::string();
    if (annotate && meta.empty()) {
        LOG_ERROR("analysis", "--analyze-annotate needs a SigMF recording (.sigmf-meta)");
        return 2;
    }
    std::string err;
    if (!ov.haveFmt && !metaReadable(g, err)) {
        LOG_ERROR("analysis", "%s; -f FMT reads it anyway", err.c_str());
        return 1;
    }
    auto f = IqFile::open(g.dataPath, err);
    if (!f) {
        LOG_ERROR("analysis", "%s", err.c_str());
        return 1;
    }
    AnaReq r;
    r.kind = kind;
    Source& src = r.reg.src;
    src.file = f;
    applyMeta(g, src.fp);
    if (g.haveRate) src.fs = g.rate;
    if (g.haveFc) src.fc = g.fc;
    if (ov.haveFmt) { src.fp.fmt = ov.fmt; src.fp.bigEndian = ov.bigEndian; }
    if (ov.haveRate) src.fs = ov.rate;
    if (ov.haveFc) src.fc = ov.fc;
    if (ov.header >= 0) src.fp.headerBytes = ov.header;
    src.fp.swapIQ = ov.swapIQ;
    if (!g.haveRate && !ov.haveRate) LOG_WARN("analysis", "sample rate unknown, assuming %s (use -r)", fmtSI(src.fs, "S/s", 4).c_str());
    const int64_t n = f->numSamples(src.fp);
    SegmentRange seg = segmentRange(seg0, seg1, src.fs, n);
    if (!seg.err.empty()) {
        LOG_ERROR("analysis", "%s", seg.err.c_str());
        return 2;
    }
    if (!seg.warn.empty()) LOG_WARN("analysis", "%s", seg.warn.c_str());
    r.reg.s0 = haveView ? std::clamp<int64_t>((int64_t)std::floor(t0 * src.fs), seg.s0, seg.s1) : seg.s0;
    r.reg.s1 = haveView ? std::clamp<int64_t>((int64_t)std::ceil(t1 * src.fs), seg.s0, seg.s1) : seg.s1;
    if (haveChan) {
        r.reg.chanEnable = true;
        r.reg.chanOffset = chanOff;
        r.reg.chanBw = chanBw;
    }
    r.corr.searchS0 = seg.s0;
    r.corr.searchS1 = seg.s1;
    r.rdop.gaps = recordingGaps(g.annotations);
    if (!anaSetOptions(r, opts, err)) {
        LOG_ERROR("analysis", "%s", err.c_str());
        return 2;
    }
    if (kind == AnaKind::Correlation && r.corr.search) {
        r.corr.searchS0 = std::clamp(r.corr.searchS0, seg.s0, seg.s1);
        r.corr.searchS1 = std::clamp(r.corr.searchS1, seg.s0, seg.s1);
    }
    if (!gpuInit(gpuMode, gpuDevice, err)) {  // the channel filter and the analysis FFTs can use it
        LOG_ERROR("gpu", "%s", err.c_str());
        return 1;
    }
    os::catchInterrupt(g_interrupted, false);
    auto res = computeAnalysis(r, [] { return g_interrupted != 0; });
    if (!res) {
        LOG_ERROR("analysis", "cancelled");
        return 1;
    }
    const std::string text = json ? analysisReportJson(*res) : analysisReport(*res);
    if (out == "-") {
        fputs(text.c_str(), stdout);
    } else {
        FILE* o = os::openFile(out, "wx");
        if (!o) {
            LOG_ERROR("analysis", "cannot make %s: %s%s", out.c_str(), errnoText(errno).c_str(),
                      errno == EEXIST ? " (wvt does not replace a file)" : "");
            return 1;
        }
        fputs(text.c_str(), o);
        if (fclose(o) != 0) {
            LOG_ERROR("analysis", "cannot write %s", out.c_str());
            return 1;
        }
        logStatus("analysis", "%s written (%s, %.0f ms)", out.c_str(), anaKindName(kind), res->seconds * 1e3);
    }
    if (!res->err.empty()) {
        LOG_ERROR("analysis", "%s", res->err.c_str());
        return 1;
    }
    if (kind == AnaKind::Correlation && !res->corr.err.empty()) {
        LOG_ERROR("analysis", "%s", res->corr.err.c_str());
        return 1;
    }
    if (annotate) {
        const auto add = detectAnnotations(res->detect.sig, src.fs);
        int removed = 0;
        if (!sigmfReplaceAnnotations(meta, kDetectGenerator, add, removed, err)) {
            LOG_ERROR("analysis", "%s", err.c_str());
            return 1;
        }
        logStatus("analysis", "%zu signals written as annotations into %s (%d replaced)", add.size(), meta.c_str(), removed);
    }
    return 0;
}

// --suppress FILE.json (issue #161): the detection, rules and suppression
// settings of a JSON file (suppressToJson's layout).
static bool loadSuppression(const std::string& path, DetectParams& d, SuppressRules& r, SuppressParams& p, std::string& err) {
    std::ifstream in(expandHome(path), std::ios::binary);
    if (!in) {
        err = "cannot read " + path;
        return false;
    }
    std::stringstream ss;
    ss << in.rdbuf();
    JsonValue v;
    if (!parseJson(ss.str(), v, err)) {
        err = path + ": " + err;
        return false;
    }
    if (!suppressFromJson(v, d, r, p, err)) {
        err = path + ": " + err;
        return false;
    }
    return true;
}

static int runExtract(const std::string& path, const CliOverrides& ov, double seg0, double seg1, bool haveRange, double t0,
                      double t1, bool haveBand, double fLo, double fHi, bool ci16, FileContainer container, const BlueOptions& blue, bool overwrite,
                      const std::string& out, const std::string& suppressPath) {
    FileMetaGuess g = guessMeta(path);
    std::string err;
    if (!ov.haveFmt && !metaReadable(g, err)) {
        LOG_ERROR("extract", "%s; -f FMT reads it anyway", err.c_str());
        return 1;
    }
    auto f = IqFile::open(g.dataPath, err);
    if (!f) {
        LOG_ERROR("extract", "%s", err.c_str());
        return 1;
    }
    ExtractConfig c;
    Source& src = c.src;
    src.file = f;
    applyMeta(g, src.fp);
    if (g.haveRate) src.fs = g.rate;
    if (g.haveFc) src.fc = g.fc;
    if (ov.haveFmt) { src.fp.fmt = ov.fmt; src.fp.bigEndian = ov.bigEndian; }
    if (ov.haveRate) src.fs = ov.rate;
    if (ov.haveFc) src.fc = ov.fc;
    if (ov.header >= 0) src.fp.headerBytes = ov.header;
    src.fp.swapIQ = ov.swapIQ;
    if (!g.haveRate && !ov.haveRate) LOG_WARN("extract", "sample rate unknown, assuming %s (use -r)", fmtSI(src.fs, "S/s", 4).c_str());
    const int64_t n = f->numSamples(src.fp);
    SegmentRange seg = segmentRange(seg0, seg1, src.fs, n);
    if (!seg.err.empty()) {
        LOG_ERROR("extract", "%s", seg.err.c_str());
        return 2;
    }
    if (!seg.warn.empty()) LOG_WARN("extract", "%s", seg.warn.c_str());
    c.limit0 = seg.s0;
    c.limit1 = seg.s1;
    c.s0 = haveRange ? (int64_t)std::llround(t0 * src.fs) : seg.s0;
    c.s1 = haveRange ? (int64_t)std::llround(t1 * src.fs) : seg.s1;
    c.fullBand = !haveBand;
    c.fLo = fLo;
    c.fHi = fHi;
    c.ci16 = ci16;
    c.container = container;
    c.blue = blue;
    c.overwrite = overwrite;
    c.sourceStart = g.startTime;
    c.path = out;
    if (!suppressPath.empty()) {
        // Find the signals in the range, and suppress those that the rules match.
        DetectParams det;
        SuppressRules rules;
        SuppressParams sp;
        if (!loadSuppression(suppressPath, det, rules, sp, err)) {
            LOG_ERROR("suppress", "%s", err.c_str());
            return 2;
        }
        if (haveBand) {
            LOG_ERROR("suppress", "--suppress exports the full band; leave out --extract-band");
            return 2;
        }
        const ExtractPlan plan = planExtract(c);
        if (!plan.err.empty()) {
            LOG_ERROR("extract", "%s", plan.err.c_str());
            return 2;
        }
        SuppressScanReq q;
        q.src = src;
        q.s0 = c.s0;
        q.s1 = c.s1;
        q.detect = det;
        os::catchInterrupt(g_interrupted, false);
        const auto res = suppressScan(q, [] { return g_interrupted != 0; });
        if (!res) {
            LOG_ERROR("suppress", "cancelled");
            return 1;
        }
        if (!res->err.empty()) {
            LOG_ERROR("suppress", "%s", res->err.c_str());
            return 2;
        }
        c.suppress = suppressBoxes(res->detect.sig, rules, res->shapes);
        c.suppressParams = sp;
        logStatus("suppress", "%zu signals found%s, %zu match the rules (%.0f ms)", res->detect.sig.size(),
                  res->detect.truncated ? " (the first only)" : "", c.suppress.size(), res->seconds * 1e3);
        if (c.suppress.empty()) LOG_WARN("suppress", "no signal matches: the copy is unchanged");
    }
    ExtractJob job;
    if (!job.start(c, err)) {
        LOG_ERROR("extract", "%s", err.c_str());
        return 2;
    }
    os::catchInterrupt(g_interrupted, false);
    int tick = 0;
    while (job.status().active) {
        if (g_interrupted) job.cancel();
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
        if (++tick % 25 == 0) logProgress("extract", "%.0f %%", job.status().progress * 100);
    }
    logProgressEnd();
    const auto st = job.status();
    if (st.cancelled) {
        LOG_ERROR("extract", "export cancelled; the output was deleted");
        return 1;
    }
    if (!st.error.empty()) {
        LOG_ERROR("extract", "export failed: %s", st.error.c_str());
        return 1;
    }
    logStatus("extract", "wrote %s (%lld samples, %s)", st.dataPath.c_str(), (long long)st.samples,
              fmtSI((double)st.bytes, "B", 4).c_str());
    if (!c.suppress.empty())
        logStatus("suppress", "%d signals suppressed%s", st.suppressed,
                  st.clipped > 0 ? (", " + std::to_string(st.clipped) + " values clipped").c_str() : "");
    return 0;
}

// Records the demodulated audio of a live stream to WAV until Ctrl+C or the duration ends.
// --list-zmq-formats (issue #101): each format of the folder, its errors and
// warnings. "*" marks the one that zmq.format selects. Exit 1 if a file has
// an error, so a script can check new files.
static int listZmqFormats(const std::string& dir, const std::string& selected) {
    printf("ZMQ message formats (%s):\n", dir.empty() ? "no config folder: the built-in format only" : dir.c_str());
    int errors = 0;
    const auto list = scanStreamFormats(dir);
    const StreamFormatEntry* sel = findStreamFormat(list, isBuiltinFormatId(selected) ? "wvt" : selected);
    for (const auto& e : list) {
        const StreamFormat& f = e.format;
        printf("%s %-22s %s\n", &e == sel ? "*" : " ", f.id.c_str(), f.builtin ? "the wvt stream (built-in)" : f.name.c_str());
        if (!f.path.empty()) printf("      file:  %s\n", f.path.c_str());
        if (!e.ok()) {
            printf("      error: %s\n", e.error.c_str());
            ++errors;
            continue;
        }
        printf("      %s\n", streamFormatSummary(f).c_str());
        for (const auto& w : e.warnings) printf("      warning: %s\n", w.c_str());
    }
    if (!sel) printf("zmq.format %s: no such format\n", selected.c_str());
    else if (!sel->ok()) printf("zmq.format %s: the file has an error\n", selected.c_str());
    else printf("* = zmq.format, the default of --device zmq\n");
    return errors || !sel || !sel->ok() ? 1 : 0;
}

static int runAudioLive(const StreamConfig& dev, const AudioParams& ap, const std::string& out, double seconds) {
    LiveEngine live(nullptr);
    std::string err;
    if (!live.start(dev, err)) {
        LOG_ERROR("audio", "%s", err.c_str());
        return 1;
    }
    auto st = live.stats();
    AudioEngine audio;
    if (!audio.startLive(live.ring(), live.format(), live.sampleRate(), ap, "", AudioOutput::None, err) ||
        !audio.startWav(expandHome(out), err)) {
        LOG_ERROR("audio", "%s", err.c_str());
        return 1;
    }
    os::catchInterrupt(g_interrupted, true);
    logStatus("audio", "recording %s %s at %s from %s to %s (Ctrl+C to stop)", audioModeName((AudioMode)ap.mode),
            fmtSI(ap.bw, "Hz", 4).c_str(), fmtSI(st.fc + ap.offset, "Hz", 9).c_str(), st.description.c_str(), out.c_str());
    int tick = 0;
    for (;;) {
        std::this_thread::sleep_for(std::chrono::milliseconds(200));
        auto as = audio.stats();
        if (g_interrupted || !live.stats().error.empty() || !as.recording) break;
        if (seconds > 0 && as.wavSeconds >= seconds) break;
        if (++tick % 5 == 0)
            logProgress("audio", "%s  channel %.1f dBFS  resyncs %lld   ", fmtSI(as.wavSeconds, "s", 4).c_str(), as.chanDb,
                    (long long)as.resyncs);
    }
    auto as = audio.stats();
    audio.stop();
    std::string devErr = live.stats().error;
    live.stop();
    logProgressEnd();
    logStatus("audio", "wrote %s (%s)", as.wavPath.c_str(), fmtSI(as.wavSeconds, "s", 5).c_str());
    if (!as.wavError.empty()) LOG_ERROR("audio", "WAV error: %s", as.wavError.c_str());
    if (!devErr.empty()) LOG_ERROR("audio", "device error: %s", devErr.c_str());
    return as.wavError.empty() && devErr.empty() ? 0 : 1;
}

// After a UI scale change: the windows of ImGui (analysis, audio, export ...)
// keep their position and size in pixels; scale them with the UI. The tables
// rescale their columns by themselves (ImGuiTable::RefScale).
static void scaleImGuiWindows(float r) {
    for (ImGuiWindow* w : GImGui->Windows) {
        w->Pos = ImVec2(w->Pos.x * r, w->Pos.y * r);
        w->Size = ImVec2(w->Size.x * r, w->Size.y * r);
        w->SizeFull = ImVec2(w->SizeFull.x * r, w->SizeFull.y * r);
    }
    // With pane windows, the positions are from the corner of the first display,
    // in pixels of the main window's scale: the native windows do not move.
    if (!(ImGui::GetIO().ConfigFlags & ImGuiConfigFlags_ViewportsEnable)) return;
    for (ImGuiViewportP* v : GImGui->Viewports)
        for (ImVec2* p : {&v->Pos, &v->Size, &v->LastPos, &v->LastSize, &v->LastPlatformPos, &v->LastPlatformSize})
            *p = ImVec2(p->x * r, p->y * r);
}

#ifdef __APPLE__
// wvt.app has its own copy of libuhd (CMakeLists.txt, "The macOS app"), so UHD
// does not find the FPGA images in the Homebrew folder by itself, and an app
// that Finder or the Dock starts gets no variables from the shell. Without
// UHD_IMAGES_DIR, use the first usual folder that exists (issue #135).
static void defaultUhdImagesDir() {
    if (const char* e = envVar("UHD_IMAGES_DIR"); e && *e) return;
    const char* home = envVar("HOME");
    const std::string candidates[] = {
        home ? std::string(home) + "/Library/Application Support/wvt/uhd_images" : std::string(),
        "/opt/homebrew/share/uhd/images",
        "/usr/local/share/uhd/images",
    };
    for (const std::string& d : candidates)
        if (!d.empty() && isDirectory(d)) {
            os::setEnv("UHD_IMAGES_DIR", d);
            return;
        }
}
#endif

int main(int argc, char** argv) {
    os::initConsole();
#ifdef __APPLE__
    defaultUhdImagesDir();
#endif
    CliOverrides ov;
    std::string path, shotPath, sessionOut;
    std::string analyzeOut, analyzeOpts, analyzeFormat;
    bool haveAnalyze = false, analyzeAnnotate = false;
    bool identifyOn = false, recordOnSignal = false, liveDetect = false, haveSignalOpt = false;
    LiveSignals liveSig;
    AnaKind analyzeKind = AnaKind::Measure;
    bool software = false, headless = false, showHelp = false;
    bool haveChan = false, haveView = false, haveSeg = false;
    std::string extractOut, suppressPath;
    bool haveExtract = false, haveExtractBand = false, extractCi16 = false, extractOverwrite = false, openExportWin = false;
    double extract0 = 0, extract1 = 0, extractLo = 0, extractHi = 0;
    double chanOff = 0, chanBw = 0, view0 = 0, view1 = 0, seg0 = -1, seg1 = -1;
    auto parsePair = [](const char* s, double& a, double& b) {
        std::string str(s);
        size_t c = str.find(':');
        return c != std::string::npos && parseSI(str.substr(0, c).c_str(), a) && parseSI(str.substr(c + 1).c_str(), b);
    };
    StreamConfig dev;
    bool haveDevice = false, haveRecord = false, noGui = false, haveGain = false, haveZmqFormat = false, havePubFormat = false;
    PublishConfig pubCfg;  // --publish (issue #96)
    bool havePublish = false;
    std::vector<std::string> devGiven;  // device fields set by options; an SDR profile leaves them (issue #88)
    RecordConfig rc;
    WaveformParams gp;
    FileGenConfig gc;
    TxConfig txc;
    bool haveGen = false, openGen = false, haveGenOut = false, haveTx = false, haveOffset = false, haveSweep = false;
    bool txDryRun = false, txConfirm = false;
    TxLimits cliLimits;  // with WVT_TX_MAX_GAIN / WVT_TX_ALLOW and the configuration file: the strictest applies
    std::string playFile, chainFile;
    std::vector<std::string> chainAdds;
    int chainLoops = -1;
    double playRate = 0;
    double genSeconds = 0;
    AudioParams ap;
    bool haveAudio = false;
    std::string audioOut, audioDevice;
    double audioVol = -6;
    // The configuration file (issue #88) comes first: it sets the defaults that
    // the environment and the options then change, the log folder among them.
    std::vector<char*> args(argv, argv + argc);
    const std::vector<std::string> cmdLine(argv, argv + argc);  // before the option parsers take theirs
    WvtConfig cfg;
    std::vector<std::string> cfgWarnings;
    std::string cfgOption, cfgDirOption, cfgFile, cfgErr;
    ConfigDir cfgDir;  // the config folder (issue #101)
    bool noConfig = false;
    if (configTakeArgs(args, cfgOption, cfgDirOption, noConfig, cfgErr) &&
        configFindDir(cfgDirOption, executableDir(), cfgDir, cfgErr) && !noConfig) {
        bool required = false;
        cfgFile = configPath(cfgOption, cfgDir, required);
        if (cfgFile.empty()) {
            // no config folder and no --config: the built-in defaults
        } else if (required || os::exists(cfgFile)) {
            if (!loadConfigFile(cfgFile, cfg, cfgWarnings, cfgErr) && !required) {
                cfgWarnings.push_back(cfgErr);  // the default file exists but cannot be read
                cfgErr.clear();
            }
        } else {
            cfgFile.clear();  // no file: the built-in defaults
        }
    }
    rc.container = cfg.recordingContainer;
    rc.blue = cfg.blue;
    rc.cf32 = cfg.recordingCf32;
    rc.maxSeconds = cfg.recordingMaxSeconds;
    pubCfg.ttl = cfg.zmqTtl;
    pubCfg.format = cfg.publishFormat;
    gc.fmt = cfg.siggenSample;
    extractCi16 = cfg.exportBandCi16;
    bool haveRecordFormat = false;  // --record-format also sets the generator file format

    float scale = (float)cfg.uiScale;
    int winW = cfg.uiWidth, winH = cfg.uiHeight;
    // A scale or a size from the user stops the automatic display scale (Windows).
    bool scaleGiven = cfg.uiScale != 1.0, sizeGiven = false;
    if (const char* e = envVar("WVT_SCALE"); e && *e) {
        double x;
        scaleGiven = true;
        if (parseSI(e, x) && x >= 0.5 && x <= 4) scale = (float)x;
        else LOG_WARN("main", "WVT_SCALE=%s is not a number from 0.5 to 4; using 1", e);
    }
    GpuMode gpuMode = GpuMode::Auto;
    parseGpuMode(cfg.gpu.c_str(), gpuMode);  // the key table checked the value
    int gpuDevice = cfg.gpuDevice;

    // Logging options come out of argv first, so the rest of the parse is logged.
    LogConfig lc;
    for (int i = 0; i < argc; ++i) lc.commandLine += (i ? " " : "") + std::string(argv[i]);
    lc.build = std::string(buildGitHash()) + (*buildVersionTag() ? std::string(" (") + buildVersionTag() + ")" : "");
    std::string logErr;
    if (!logParseArgs(args, lc, logErr)) {
        LOG_ERROR("main", "%s", logErr.c_str());
        return 2;
    }
    // The file's log folder is below --log-dir and $WVT_LOG_DIR.
    if (const char* e = envVar("WVT_LOG_DIR"); lc.dir.empty() && !cfg.logFolder.empty() && !(e && *e))
        lc.dir = expandHome(cfg.logFolder);
    logInit(lc);
    if (!cfgErr.empty()) {
        LOG_ERROR("config", "%s", cfgErr.c_str());
        return 2;
    }
    for (const auto& w : cfgWarnings) LOG_WARN("config", "%s", w.c_str());
    setStreamFormatDir(cfgDir.path);  // the zmq_*.ini message formats (issue #101)
    if (cfgDir.path.empty()) LOG_DEBUG("config", "no config folder");
    else LOG_INFO("config", "config folder %s (%s)", cfgDir.path.c_str(), cfgDir.why.c_str());
    if (const std::string note = configUnusedNote(cfgDir); !note.empty()) LOG_INFO("config", "%s", note.c_str());
    if (noConfig) LOG_INFO("config", "no configuration file (--no-config)");
    else if (cfgFile.empty()) LOG_DEBUG("config", "no configuration file; built-in defaults");
    else LOG_INFO("config", "read %s: %zu settings", cfgFile.c_str(), cfg.origin.size());
    if (const char* e = envVar("WVT_GPU"); e && *e && !parseGpuMode(e, gpuMode))
        LOG_WARN("main", "WVT_GPU=%s is not auto, on or off; using auto", e);
    // --write-config without FILE (the last word, or an option after it; "-"
    // alone is the terminal): the parser wants a value, so give it a marker.
    for (size_t i = 1; i < args.size(); ++i) {
        if (std::strcmp(args[i], "--write-config") != 0) continue;
        const char* next = i + 1 < args.size() ? args[i + 1] : nullptr;
        if (!next || (next[0] == '-' && next[1] != '\0')) args.insert(args.begin() + (std::ptrdiff_t)i + 1, kWriteConfigDefault);
    }
    argc = (int)args.size();
    args.push_back(nullptr);
    argv = args.data();

    // The options (issue #54): one table for parsing and for --help.
    int exitNow = -1;  // set by the options that print and exit
    auto bad = [](const char* fmt, const char* what = "") {
        LOG_ERROR("main", fmt, what);
        return false;
    };
    // A number with SI suffixes into `dst`; `then` runs after a good value.
    auto si = [&](const char* name, double& dst, const std::function<void()>& then = {}) -> CliParser::Handler {
        return [&dst, name, then, &bad](const char* v) {
            if (!parseSI(v, dst)) return bad("bad value for %s", name);
            if (then) then();
            return true;
        };
    };
    auto pair = [&](const char* msg, double& a, double& b, const std::function<bool()>& then = {}) -> CliParser::Handler {
        return [&a, &b, msg, then, &parsePair, &bad](const char* v) {
            if (!parsePair(v, a, b)) return bad("%s", msg);
            return then ? then() : true;
        };
    };
    auto flag = [](bool& b) -> CliParser::Handler { return [&b](const char*) { return b = true; }; };
    // A whole number in [lo, hi]. atoi() took "abc" as 0, and for some options
    // 0 means "forever" (issue #54).
    auto whole = [](const char* name, const char* v, long long lo, long long hi, long long& out) {
        char* end = nullptr;
        errno = 0;
        out = strtoll(v, &end, 10);
        if (end == v || *end || errno == ERANGE || out < lo || out > hi) {
            LOG_ERROR("main", "%s wants a whole number from %lld to %lld (got '%s')", name, lo, hi, v);
            return false;
        }
        return true;
    };
    auto text = [](std::string& s) -> CliParser::Handler { return [&s](const char* v) { s = v; return true; }; };

    CliParser cli;
    cli.section("options:");
    cli.add("-f", "--format", "FMT", "cf32 | cf64 | ci16 | ci32 | ci8 | cu8  (suffix _be for big-endian)", [&](const char* v) {
        if (!parseFormatName(v, ov.fmt, ov.bigEndian)) return bad("unknown format '%s'", v);
        return ov.haveFmt = true;
    });
    cli.add("-r", "--rate", "HZ", "sample rate, SI suffixes allowed (e.g. 2.4M)", [&](const char* v) {
        if (!parseSI(v, ov.rate) || ov.rate <= 0) return bad("bad rate");
        return ov.haveRate = true;
    });
    cli.add("-c", "--fc", "HZ", "center frequency (e.g. 915M)", [&](const char* v) {
        if (!parseSI(v, ov.fc)) return bad("bad center frequency");
        return ov.haveFc = true;
    });
    cli.add("-H", "--header", "BYTES", "bytes to skip at the start of the file", [&](const char* v) {
        long long n;
        if (!whole("--header", v, 0, LLONG_MAX, n)) return false;
        ov.header = n;
        return true;
    });
    cli.add(nullptr, "--swap-iq", nullptr, "swap I and Q", flag(ov.swapIQ));
    cli.add(nullptr, "--chan", "OFF:BW", "enable the channel filter, e.g. --chan 300k:150k",
            pair("--chan wants OFFSET:BW", chanOff, chanBw, [&] { return haveChan = true; }));
    cli.add(nullptr, "--segment", "T0:T1",
            "load only this part of the file, in seconds; -1 = file\nstart / end, e.g. --segment 40:50 or --segment 40:-1",
            pair("--segment wants T0:T1 (-1 = file start / end)", seg0, seg1, [&] {
                if (seg0 >= 0 && seg1 >= 0 && seg1 <= seg0) return bad("--segment end must be after its start");
                return haveSeg = true;
            }));
    cli.add(nullptr, "--view", "T0:T1", "initial time range in seconds, e.g. --view 0.5:0.52",
            pair("--view wants T0:T1", view0, view1, [&] { return haveView = true; }));
    cli.add(nullptr, "--software", nullptr, "force the software renderer (no OpenGL)", flag(software));
    cli.add(nullptr, "--headless", nullptr,
            "draw the window in memory, with no display or X server\n"
            "(with --screenshot or --session-out)",
            flag(headless));
    cli.add(nullptr, "--scale", "S", "UI scale factor (default 1, or $WVT_SCALE)", [&](const char* v) {
        double x;
        if (!parseSI(v, x) || x < 0.5 || x > 4) return bad("--scale wants a number from 0.5 to 4");
        scale = (float)x;
        scaleGiven = true;
        return true;
    });
    cli.add(nullptr, "--geometry", "WxH", "initial window size (default 1600x950)", [&](const char* v) {
        const std::string s = v;
        const size_t x = s.find('x');
        long long w = 0, h = 0;
        if (x == std::string::npos) return bad("--geometry wants WxH, e.g. 1600x950");
        if (!whole("--geometry width", s.substr(0, x).c_str(), 100, 16384, w) ||
            !whole("--geometry height", s.substr(x + 1).c_str(), 100, 16384, h))
            return false;
        winW = (int)w;
        winH = (int)h;
        sizeGiven = true;
        return true;
    });
    cli.add(nullptr, "--screenshot", "F", "render, write a PPM screenshot to F and exit", text(shotPath));
    cli.add(nullptr, "--session-out", "F", "open the file and options, write a file session to F and exit", text(sessionOut));
    cli.add(nullptr, "--analyze", "KIND",
            "open the Analysis window on this tab: measure | spectrum | histogram |\n"
            "constellation | pulses | correlation | symbols | cyclo | demod | detect | phasenoise | rangedoppler |\n"
            "identify\n"
            "(with --analyze-out: no window; the region is --view, else the segment)",
            [&](const char* v) {
                if (!anaKindFromName(v, analyzeKind)) return bad("--analyze: unknown kind '%s'", v);
                return haveAnalyze = true;
            });
    cli.add(nullptr, "--analyze-out", "F", "write the --analyze result to F as text and CSV (- = the terminal) and exit",
            text(analyzeOut));
    cli.add(nullptr, "--analyze-format", "text|json", "the format of --analyze-out (default: json when F ends in .json, else text)",
            [&](const char* v) {
                analyzeFormat = v;
                if (analyzeFormat != "text" && analyzeFormat != "json") return bad("--analyze-format wants text or json");
                return true;
            });
    cli.add(nullptr, "--analyze-annotate", nullptr,
            "with --analyze detect: also write the signals into the recording's\n"
            ".sigmf-meta as annotations (replaces the ones wvt wrote before)",
            flag(analyzeAnnotate));
    static const std::string analyzeOptHelp = std::string("settings of the analysis, e.g. nfft=65536,band=10k:20k:\n") + analysisOptionHelp();
    cli.add(nullptr, "--analyze-opt", "K=V,...", analyzeOptHelp.c_str(), text(analyzeOpts));
    cli.add(nullptr, "--gpu", "auto|on|off", "GPU processing, CUDA or Metal (default auto, or $WVT_GPU);\non = stop if no GPU can be used",
            [&](const char* v) {
                if (!parseGpuMode(v, gpuMode)) return bad("--gpu wants auto, on or off");
                return true;
            });
    cli.add(nullptr, "--gpu-device", "N", "use GPU N (see --list-devices)", [&](const char* v) {
        long long n;
        if (!whole("--gpu-device", v, 0, 63, n)) return false;
        gpuDevice = (int)n;
        return true;
    });
    cli.note("-v", "--verbose", "[LEVEL]",
             "print log messages to the console: debug | info | warn | error\n(default info; without -v only warnings and errors print)");
    cli.note(nullptr, "--log-dir", "DIR", "log file folder (default $WVT_LOG_DIR, then " WVT_TEMP_TEXT ")");
    cli.note(nullptr, "--no-log-file", nullptr, "don't write wvt_log_<date>_<time>.log");
    cli.note(nullptr, "--config", "FILE", "configuration file (default $WVT_CONFIG, then wvt.conf in the config folder)");
    cli.note(nullptr, "--config-dir", "DIR",
             "config folder (default: the first that exists of config/ next to the program,\n"
             "config/ in the folder above it, " WVT_USER_CONFIG_TEXT ")");
    cli.note(nullptr, "--no-config", nullptr, "read no configuration file: the built-in defaults");
    std::string writeConfig;
    bool showConfig = false, forceWrite = false;
    cli.add(nullptr, "--write-config", "[FILE]",
            "write a configuration file with every key and exit\n"
            "(- = the terminal; no FILE = wvt.conf in the config folder, else " WVT_USER_CONFIG_TEXT "/wvt.conf)",
            text(writeConfig));
    cli.add(nullptr, "--force", nullptr, "with --write-config: replace an existing file", flag(forceWrite));
    cli.add(nullptr, "--show-config", nullptr, "print each setting, its value and where it came from, and exit",
            flag(showConfig));
    cli.action("-h", "--help", "show this help", [&](const char*) {
        exitNow = 0;
        showHelp = true;
        return true;
    });

    cli.section("live devices (-c and -r set the tuning):");
    cli.add(nullptr, "--device", "DEV",
            "rtlsdr[:INDEX|SERIAL] | uhd[:ARGS] | bb[:SERIAL] | skiq[:SERIAL|#N] | zmq[:ADDR] | sim\n"
            "e.g. --device uhd  --device uhd:addr=192.168.10.2  --device rtlsdr:0  --device bb  --device skiq:#0\n"
            "zmq receives the stream of another wvt (--publish): ADDR is HOST[:PORT] of the publisher (TCP),\n"
            "or udp:// and an address of this computer, or a multicast group (UDP)\n"
            "(default: zmq.address, else this computer's address, port 5600);\n"
            "with --zmq-format, ADDR is where the format receives (default: the format file's address)",
            [&](const char* v) {
                const std::string s = v;
                const size_t c = s.find(':');
                dev.driver = s.substr(0, c);
                dev.args = c == std::string::npos ? "" : s.substr(c + 1);
                return haveDevice = true;
            });
    cli.add(nullptr, "--zmq-format", "NAME",
            "the message format of --device zmq: wvt (the built-in format) or the NAME of\n"
            "<config folder>/zmq_NAME.ini (default: zmq.format, else wvt); see --list-zmq-formats",
            [&](const char* v) {
                dev.format = v;
                return haveZmqFormat = true;
            });
    cli.action(nullptr, "--list-zmq-formats", "print the ZMQ message formats of the config folder, with their errors, and exit",
               [&](const char*) {
                   exitNow = listZmqFormats(streamFormatDir(), cfg.zmqFormat);
                   return true;
               });
    cli.add(nullptr, "--gain", "DB|auto", "receiver gain (default 30 dB)", [&](const char* v) {
        if (std::string(v) == "auto") dev.agc = true;
        else if (!parseSI(v, dev.gain)) return bad("bad gain");
        devGiven.insert(devGiven.end(), {"gain", "agc"});
        return haveGain = true;
    });
    cli.add(nullptr, "--ref-level", "DBM", "BB60: strongest expected input (default -20 dBm)", [&](const char* v) {
        if (!parseSI(v, dev.gain)) return bad("bad reference level");
        devGiven.emplace_back("gain");
        return haveGain = true;
    });
    cli.add(nullptr, "--atten", "auto|0|10|20|30", "BB60 attenuator (default auto)", [&](const char* v) {
        const std::string s = v;
        if (s == "auto") dev.bbAtten = -1;
        else if (s == "0" || s == "10" || s == "20" || s == "30") dev.bbAtten = s[0] - '0';
        else return bad("--atten wants auto, 0, 10, 20 or 30");
        devGiven.emplace_back("atten");
        return true;
    });
    cli.add(nullptr, "--bb-amp", "auto|0-3", "BB60 amplifier setting (default auto)", [&](const char* v) {
        const std::string s = v;
        if (s == "auto") dev.bbAmp = -1;
        else if (s.size() == 1 && s[0] >= '0' && s[0] <= '3') dev.bbAmp = s[0] - '0';
        else return bad("--bb-amp wants auto or 0-3");
        devGiven.emplace_back("amp");
        return true;
    });
    cli.add(nullptr, "--ext-ref", nullptr, "BB60: lock to a 10 MHz reference on port 1; Sidekiq: use the external reference clock",
            [&](const char*) {
                devGiven.emplace_back("ext_ref");
                return dev.extRef = true;
            });
    cli.add(nullptr, "--antenna", "NAME", "USRP receive antenna (e.g. RX2, TX/RX) or Sidekiq RF port (e.g. \"J3 (RX A2)\" or J1; default: the device's)",
            [&](const char* v) {
                dev.antenna = v;
                devGiven.emplace_back("port");
                return true;
            });
    cli.add(nullptr, "--usrp-channel", "N", "USRP receive / transmit channel (X310, N310, X410 have several; default 0)",
            [&](const char* v) {
                long long c;
                if (!whole("--usrp-channel", v, 0, 63, c)) return false;
                dev.channel = txc.channel = (int)c;
                devGiven.emplace_back("channel");
                return true;
            });
    cli.add(nullptr, "--ref", "SRC", "USRP clock and time reference: internal | external | gpsdo", [&](const char* v) {
        dev.ref = txc.ref = v;
        devGiven.emplace_back("ref");
        return true;
    });
    cli.add(nullptr, "--bandwidth", "HZ", "USRP analog / BB60 I/Q / Sidekiq RF bandwidth (default: automatic)", [&](const char* v) {
        if (!parseSI(v, dev.bandwidth)) return bad("bad bandwidth");
        devGiven.emplace_back("bandwidth");
        return true;
    });
    cli.add(nullptr, "--bias-tee", nullptr, "RTL-SDR: power an LNA / active antenna over the coax", [&](const char*) {
        devGiven.emplace_back("bias_tee");
        return dev.biasTee = true;
    });
    cli.add(nullptr, "--direct-sampling", "I|Q", "RTL-SDR: HF direct sampling (v3: Q)", [&](const char* v) {
        const std::string s = v;
        dev.directSampling = (s == "I" || s == "i" || s == "1") ? 1 : (s == "Q" || s == "q" || s == "2") ? 2 : 0;
        devGiven.emplace_back("direct_sampling");
        return true;
    });
    cli.add(nullptr, "--ppm", "N", "RTL-SDR frequency correction", [&](const char* v) {
        long long n;
        if (!whole("--ppm", v, -1000, 1000, n)) return false;
        dev.ppm = (int)n;
        devGiven.emplace_back("ppm");
        return true;
    });
    cli.action(nullptr, "--list-devices", "print attached devices and GPUs, and exit", [&](const char*) {
        auto devices = enumerateDevices();
        configApplyZmqAddress(cfg, devices);
        for (const auto& d : devices) {
            const SdrProfile* p = configProfileFor(cfg, d);
            printf("%-8s %-28s %s%s\n", d.driver.c_str(), d.args.c_str(), d.label.c_str(),
                   p ? ("   [config sdr." + std::to_string(p->index) + "]").c_str() : "");
        }
        printf("\nGPUs (--gpu-device N):\n");
        for (const auto& g : gpuListDevices()) printf("  %s\n", g.c_str());
        exitNow = 0;
        return true;
    });

    cli.section("recording (needs --device):");
    cli.add(nullptr, "--record", "PREFIX", "record to PREFIX_<date>_<time>_<fc>_<rate>.<ext>", [&](const char* v) {
        rc.prefix = v;
        return haveRecord = true;
    });
    cli.add(nullptr, "--record-format", "sigmf|raw|blue", "(default sigmf; blue = a BLUE .tmp file)", [&](const char* v) {
        const std::string s = v;
        if (!parseContainerName(s, rc.container)) return bad("--record-format wants sigmf, raw or blue");
        return haveRecordFormat = true;
    });
    cli.add(nullptr, "--blue-type", "1000|2000", "BLUE files: one stream, or frames of --blue-frame (default 1000)",
            [&](const char* v) {
                const std::string s = v;
                if (s != "1000" && s != "2000") return bad("--blue-type wants 1000 or 2000");
                rc.blue.framed = s == "2000";
                return true;
            });
    cli.add(nullptr, "--blue-frame", "N", "samples per frame of a type 2000 BLUE file (default 1024)", [&](const char* v) {
        char* end = nullptr;
        const long long n = strtoll(v, &end, 10);
        if (end == v || *end || n < 1 || n > BlueOptions::kMaxFrame)
            return bad("--blue-frame wants 1 to %s samples", std::to_string(BlueOptions::kMaxFrame).c_str());
        rc.blue.frame = (int)n;
        return true;
    });
    cli.add(nullptr, "--record-sample", "native|cf32", "(default native: cu8 for RTL-SDR, ci16 for USRP and BB60)",
            [&](const char* v) {
                const std::string s = v;
                if (s != "native" && s != "cf32") return bad("--record-sample wants native or cf32");
                rc.cf32 = s == "cf32";
                return true;
            });
    cli.add(nullptr, "--record-duration", "T", "stop after T seconds, e.g. 30", [&](const char* v) {
        if (!parseSI(v, rc.maxSeconds) || rc.maxSeconds <= 0) return bad("bad --record-duration");
        return true;
    });
    cli.add(nullptr, "--record-on-signal", nullptr,
            "with --record: wait for a signal, record it, and wait for the next one.\n"
            "Signals that are on at the start do not count. --chan limits the band",
            flag(recordOnSignal));
    cli.add(nullptr, "--live-detect", nullptr, "mark the signals on the live waterfall", flag(liveDetect));
    cli.add(nullptr, "--signal-opt", "K=V,...",
            "settings of --live-detect and --record-on-signal: threshold (dB over the\n"
            "noise, default 10), min-bw, min-duration, gap, before (s to record before\n"
            "the signal, default 0.25), after (s after it, default 1), count (stop after\n"
            "this many recordings), e.g. threshold=15,min-duration=50m,count=10",
            [&](const char* v) {
                std::string err;
                haveSignalOpt = true;
                return liveSignalOptions(v, liveSig.detect, liveSig.trigger, liveSig.maxRecordings, err) ||
                       bad("--signal-opt: %s", err.c_str());
            });
    cli.add(nullptr, "--no-gui", nullptr, "record or publish without opening a window (Ctrl+C stops)", flag(noGui));

    cli.section("network stream (needs --device):");
    cli.add(nullptr, "--publish", "ADDR",
            "publish the live stream: listen on ADDR, [HOST|*]:PORT (\"\" = *:5600), for any number of\n"
            "subscribers over TCP (--device zmq:THIS_HOST:PORT); or udp://a.b.c.d[:PORT] (the subscriber)\n"
            "or a multicast group [IFACE;]GROUP[:PORT] to send on UDP (default port 5600).\n"
            "With a tcp --publish-format: HOST:PORT (*:PORT listens on all interfaces), or \"\" for the file's address",
            [&](const char* v) {
                pubCfg.address = v;
                return havePublish = true;
            });
    cli.add(nullptr, "--publish-format", "NAME",
            "the message format of --publish: wvt (the built-in format) or the NAME of\n"
            "<config folder>/zmq_NAME.ini (default: publish.format, else wvt); see --list-zmq-formats",
            [&](const char* v) {
                pubCfg.format = v;
                return havePubFormat = true;
            });
    cli.add(nullptr, "--publish-ttl", "N", "multicast hops (default zmq.ttl, 1: the local network only)", [&](const char* v) {
        long long n;
        if (!whole("--publish-ttl", v, 1, 255, n)) return false;
        pubCfg.ttl = (int)n;
        return true;
    });

    cli.section("signal generator (-c sets the center frequency, -r the sample rate):");
    cli.add(nullptr, "--siggen", nullptr, "open the signal generator window", flag(openGen));
    cli.add(nullptr, "--gen", "cw|pulsed|playback", "waveform mode (also opens the window)", [&](const char* v) {
        const std::string s = v;
        if (s != "cw" && s != "pulsed" && s != "playback") return bad("--gen wants cw, pulsed or playback");
        gp.mode = s == "cw" ? GenMode::CW : s == "pulsed" ? GenMode::Pulsed : GenMode::Playback;
        return haveGen = true;
    });
    // These set a generator value, so they also open the generator.
    const auto gen = [&](const char* name, double& dst, const std::function<void()>& then = {}) {
        return si(name, dst, [&, then] {
            if (then) then();
            haveGen = true;
        });
    };
    cli.add(nullptr, "--offset", "HZ", "carrier offset from the center (default 100k)",
            gen("--offset", gp.offset, [&] { haveOffset = true; }));
    cli.add(nullptr, "--amp", "DBFS", "peak amplitude (default -6)", gen("--amp", gp.ampDb));
    cli.add(nullptr, "--drift", "HZ", "CW frequency drift per second", gen("--drift", gp.driftHzPerSec));
    cli.add(nullptr, "--sweep", "FROM:TO",
            "frequency sweep, offsets from the center (e.g. -400k:400k); CW or,\nwith --gen pulsed, pulse to pulse",
            pair("--sweep wants A:B", gp.fFrom, gp.fTo, [&] {
                if (gp.fSweep == SweepShape::Off) gp.fSweep = SweepShape::RampUp;
                return haveGen = haveSweep = true;
            }));
    const auto shape = [&](const char* name, SweepShape& dst) -> CliParser::Handler {
        return [&, name](const char* v) {
            const std::string s = v;
            const SweepShape sh = s == "up" ? SweepShape::RampUp : s == "down" ? SweepShape::RampDown
                                : s == "tri" ? SweepShape::Triangle : SweepShape::Off;
            if (sh == SweepShape::Off) return bad("%s wants up, down or tri", name);
            dst = sh;
            return haveGen = haveSweep = true;
        };
    };
    cli.add(nullptr, "--sweep-shape", "up|down|tri", "frequency sweep shape", shape("--sweep-shape", gp.fSweep));
    cli.add(nullptr, "--sweep-step", "HZ:DWELL", "stepped frequency sweep",
            pair("--sweep-step wants A:B", gp.fStep, gp.fDwell, [&] {
                gp.fSweep = SweepShape::Stepped;
                return haveGen = haveSweep = true;
            }));
    cli.add(nullptr, "--sweep-time", "S", "sweep period", [&](const char* v) {
        if (!parseSI(v, gp.sweepPeriod)) return bad("bad --sweep-time");
        return haveGen = haveSweep = true;
    });
    cli.add(nullptr, "--level-sweep", "FROM:TO", "level sweep in dBFS over the same period (CW or pulsed)",
            pair("--level-sweep wants A:B", gp.aFrom, gp.aTo, [&] {
                if (gp.aSweep == SweepShape::Off) gp.aSweep = SweepShape::RampUp;
                return haveGen = haveSweep = true;
            }));
    cli.add(nullptr, "--level-shape", "up|down|tri", "level sweep shape (sweeps repeat until stopped)",
            shape("--level-shape", gp.aSweep));
    cli.add(nullptr, "--pri", "S", "pulse repetition interval", gen("--pri", gp.pri));
    cli.add(nullptr, "--prf", "HZ", "pulse repetition frequency (sets --pri to 1/HZ)", [&](const char* v) {
        double f;
        if (!parseSI(v, f)) return bad("bad value for %s", "--prf");
        gp.pri = f > 0 ? 1 / f : 0;
        return haveGen = true;
    });
    cli.add(nullptr, "--pw", "S", "pulse width, edges included", gen("--pw", gp.pw));
    cli.add(nullptr, "--edge", "rect|linear|cos|gauss", "pulse edge shape", [&](const char* v) {
        const std::string s = v;
        if (s == "rect") gp.edge = EdgeShape::Rect;
        else if (s == "linear") gp.edge = EdgeShape::Linear;
        else if (s == "cos") gp.edge = EdgeShape::RaisedCos;
        else if (s == "gauss") gp.edge = EdgeShape::Gaussian;
        else return bad("--edge wants rect, linear, cos or gauss");
        return haveGen = true;
    });
    cli.add(nullptr, "--rise", "S", "rise time of the pulse edge", gen("--rise", gp.rise));
    cli.add(nullptr, "--fall", "S", "fall time of the pulse edge", gen("--fall", gp.fall));
    cli.add(nullptr, "--stagger", "S,S,..", "PRIs used in turn", [&](const char* v) {
        const std::string s = v;
        std::string tok;
        gp.stagger.clear();
        for (size_t k = 0; k <= s.size(); ++k) {
            if (k == s.size() || s[k] == ',') {
                double x;
                if (!parseSI(tok.c_str(), x)) return bad("bad --stagger list");
                gp.stagger.push_back(x);
                tok.clear();
            } else {
                tok += s[k];
            }
        }
        gp.priPattern = PriPattern::Stagger;
        return haveGen = true;
    });
    cli.add(nullptr, "--jitter", "PCT", "random PRI jitter in percent",
            gen("--jitter", gp.jitterPct, [&] { gp.priPattern = PriPattern::Jitter; }));
    cli.add(nullptr, "--seed", "N", "random seed for the jitter and the noise", [&](const char* v) {
        long long n;
        if (!whole("--seed", v, 0, UINT32_MAX, n)) return false;
        gp.seed = (uint32_t)n;
        return true;
    });
    cli.add(nullptr, "--burst", "N[:GAP]", "N pulses per burst, GAP seconds of extra silence after each", [&](const char* v) {
        const std::string s = v;
        const size_t c = s.find(':');
        long long n;
        if (!whole("--burst", s.substr(0, c).c_str(), 0, INT_MAX, n)) return false;
        gp.burstPulses = (int)n;
        if (c != std::string::npos && !parseSI(s.substr(c + 1).c_str(), gp.burstGap)) return bad("--burst wants N or N:GAP");
        return haveGen = true;
    });
    cli.add(nullptr, "--delay", "S", "silence before the first pulse", gen("--delay", gp.startDelay));
    cli.add(nullptr, "--lfm", "up|down|tri:BW", "chirp each pulse, e.g. --lfm up:2M", [&](const char* v) {
        const std::string s = v;
        const size_t c = s.find(':');
        const std::string dir = s.substr(0, c);
        gp.intra = dir == "up" ? IntraMod::LfmUp : dir == "down" ? IntraMod::LfmDown : dir == "tri" ? IntraMod::LfmTriangle : IntraMod::None;
        if (gp.intra == IntraMod::None || c == std::string::npos || !parseSI(s.substr(c + 1).c_str(), gp.chirpBw))
            return bad("--lfm wants up|down|tri:BW, e.g. up:2M");
        return haveGen = true;
    });
    cli.add(nullptr, "--barker", "N", "Barker phase code (2 3 4 5 7 11 13)", [&](const char* v) {
        long long n;
        if (!whole("--barker", v, 0, INT_MAX, n)) return false;
        gp.intra = IntraMod::Barker;
        gp.barkerLen = (int)n;
        return haveGen = true;
    });
    cli.add(nullptr, "--play", "FILE",
            "play back a SigMF or raw IQ recording (-f overrides its format;\nits rate and frequency become -r and -c unless given)",
            [&](const char* v) {
                playFile = v;
                gp.mode = GenMode::Playback;
                return haveGen = true;
            });
    cli.add(nullptr, "--play-rate", "HZ", "the recording's sample rate (resampled to -r if different)",
            gen("--play-rate", playRate));
    cli.add(nullptr, "--play-segment", "START:LEN", "play part of it (LEN 0 = to the end)",
            pair("--play-segment wants START:LEN, e.g. 0.5:0.1", gp.playStart, gp.playLen));
    cli.add(nullptr, "--play-gap", "S", "silence between repeats", gen("--play-gap", gp.playGap));
    cli.add(nullptr, "--play-once", nullptr, "don't repeat", [&](const char*) {
        gp.playLoop = false;
        return true;
    });
    cli.add(nullptr, "--chain", "FILE", "play a chain saved from the window (.wvtchain.json)", [&](const char* v) {
        chainFile = v;
        return haveGen = true;
    });
    cli.add(nullptr, "--chain-add", "PATH[@OFFSET][:N]",
            "add a recording to the chain (repeatable), played N times,\n"
            "e.g. b13.sigmf-meta@250k:3; the first sets -r and -c unless given",
            [&](const char* v) {
                chainAdds.push_back(v);
                return haveGen = true;
            });
    cli.add(nullptr, "--chain-loops", "N", "passes through the chain (default 0 = until stopped)", [&](const char* v) {
        long long n;
        if (!whole("--chain-loops", v, 0, INT_MAX, n)) return false;
        chainLoops = (int)n;
        return true;
    });
    cli.add(nullptr, "--snr", "DB", "add noise at this signal-to-noise ratio",
            gen("--snr", gp.snrDb, [&] { gp.noise = true; }));
    cli.add(nullptr, "--dc", "I:Q", "DC offset", pair("--dc wants A:B", gp.dcI, gp.dcQ, [&] { return haveGen = true; }));
    cli.add(nullptr, "--iq", "GAIN_DB:PHASE_DEG", "I/Q imbalance",
            pair("--iq wants A:B", gp.iqGainDb, gp.iqPhaseDeg, [&] { return haveGen = true; }));
    cli.add(nullptr, "--linewidth", "HZ", "phase noise linewidth", gen("--linewidth", gp.linewidth));
    cli.add(nullptr, "--gen-out", "PREFIX", "write to a file and exit (format via --record-format)", [&](const char* v) {
        gc.rec.prefix = v;
        return haveGenOut = true;
    });
    cli.add(nullptr, "--gen-sample", "cf32|ci16|ci8|cu8", "file sample format (default cf32)", [&](const char* v) {
        bool be;
        if (!parseFormatName(v, gc.fmt, be) || be ||
            !(gc.fmt == SampleFormat::CF32 || gc.fmt == SampleFormat::CI16 || gc.fmt == SampleFormat::CI8 || gc.fmt == SampleFormat::CU8))
            return bad("--gen-sample wants cf32, ci16, ci8 or cu8");
        return true;
    });
    cli.add(nullptr, "--gen-duration", "T", "file length (default 1 s), or how long --tx transmits", si("--gen-duration", genSeconds));
    cli.add(nullptr, "--gen-pulses", "N", "file length in pulses, plays, sweeps or chain passes", [&](const char* v) {
        long long n;
        if (!whole("--gen-pulses", v, 0, LLONG_MAX, n)) return false;
        gc.pulses = n;
        return true;
    });
    cli.add(nullptr, "--gen-annotate", nullptr, "SigMF: one annotation per pulse, play, sweep or chain item",
            flag(gc.annotatePulses));
    cli.add(nullptr, "--tx", nullptr, "TRANSMIT with a USRP or a Sidekiq until Ctrl+C (or --gen-duration)", flag(haveTx));
    cli.add(nullptr, "--tx-device", "DEV",
            "the transmitter: uhd[:ARGS] | skiq[:SERIAL|#N] (default uhd)\n"
            "e.g. --tx-device uhd:serial=31A2B3C  --tx-device skiq  --tx-device skiq:#0",
            [&](const char* v) {
                const std::string s = v;
                const size_t c = s.find(':');
                txc.driver = s.substr(0, c);
                txc.args = c == std::string::npos ? "" : s.substr(c + 1);
                if (txc.driver != "uhd" && txc.driver != "skiq") return bad("--tx-device: use uhd or skiq");
                return true;
            });
    cli.add(nullptr, "--tx-gain", "DB",
            "transmit gain (default 0); Sidekiq: dB above the most attenuation, so 0 is the lowest power",
            si("--tx-gain", txc.gain));
    cli.add(nullptr, "--tx-args", "ARGS", "the transmitter's device args (USRP: e.g. serial=31A2B3C; Sidekiq: serial or #N;\n"
            "default: the first device found)", text(txc.args));
    cli.add(nullptr, "--tx-antenna", "NAME",
            "transmit port (USRP: e.g. TX/RX, default the channel's first; Sidekiq: e.g. \"J1 (TX A1)\",\n"
            "default handle A1 on its port)", text(txc.antenna));
    cli.add(nullptr, "--tx-dry-run", nullptr, "show what --tx would transmit, check the limits, and exit", [&](const char*) {
        return haveTx = txDryRun = true;
    });
    cli.add(nullptr, "--tx-confirm", nullptr, "transmit without asking (needed when stdin is not a terminal)", flag(txConfirm));
    cli.add(nullptr, "--tx-max-gain", "DB", "refuse a higher transmit gain, also in the GUI (env WVT_TX_MAX_GAIN)",
            si("--tx-max-gain", cliLimits.maxGain));
    cli.add(nullptr, "--tx-allow", "LO:HI,..", "transmit only inside these bands, also in the GUI (env WVT_TX_ALLOW)",
            [&](const char* v) {
                std::string err;
                if (!parseTxBands(v, cliLimits.allow, err)) return bad("--tx-allow: %s", err.c_str());
                return true;
            });

    cli.section("export part of a file (the --segment limits it; --record-format sigmf|raw|blue):");
    cli.add(nullptr, "--extract-out", "PATH", "write it to PATH (.sigmf-data / .sigmf-meta, .tmp, or raw) and exit",
            text(extractOut));
    cli.add(nullptr, "--extract", "T0:T1", "time range in seconds (default: the whole segment)",
            pair("--extract wants T0:T1", extract0, extract1, [&] { return haveExtract = true; }));
    cli.add(nullptr, "--extract-band", "LO:HI",
            "only this band (absolute Hz), mixed to 0 Hz, filtered and\ndecimated; without it the samples are copied unchanged",
            pair("--extract-band wants LO:HI", extractLo, extractHi, [&] { return haveExtractBand = true; }));
    cli.add(nullptr, "--extract-format", "cf32|ci16", "band output format (default cf32)", [&](const char* v) {
        const std::string s = v;
        if (s != "cf32" && s != "ci16") return bad("--extract-format wants cf32 or ci16");
        extractCi16 = s == "ci16";
        return true;
    });
    cli.add(nullptr, "--extract-overwrite", nullptr, "replace existing output files", flag(extractOverwrite));
    cli.add(nullptr, "--suppress", "FILE.json",
            "suppress the signals that the rules in FILE.json match (issue #161):\nwith --extract-out, in the exported "
            "copy (full band); else\nopen the Suppression window (Ctrl+U) with these settings",
            text(suppressPath));
    cli.add(nullptr, "--identify", nullptr, "label each signal in the view with a best guess of what it is\n(the Identify button)",
            flag(identifyOn));
    cli.add(nullptr, "--export-window", nullptr, "open the export window (Ctrl+E): the --chan band, or the view",
            flag(openExportWin));

    cli.section("audio (the channel comes from --chan OFFSET:BW; without it: 0 Hz, the mode's width):");
    cli.add(nullptr, "--audio", "am|nfm|wfm|usb|lsb|cw", "open the audio window and play", [&](const char* v) {
        std::string s = v;
        for (auto& c : s) c = (char)tolower(c);
        if (!parseAudioMode(s, ap.mode)) return bad("--audio wants am, nfm, wfm, usb, lsb or cw");
        return haveAudio = true;
    });
    cli.add(nullptr, "--audio-out", "FILE.wav",
            "demodulate to WAV and exit: the file (or --view range),\nor with --device the live stream until Ctrl+C / --record-duration",
            text(audioOut));
    cli.add(nullptr, "--audio-device", "NAME", "sound output (default: system default)", text(audioDevice));
    cli.action(nullptr, "--list-audio-devices", "print sound output devices and exit", [&](const char*) {
        std::string err;
        auto devs = listAudioDevices(err);
        exitNow = 1;
        if (!err.empty()) return bad("%s", err.c_str());
        for (const auto& d : devs) printf("%s%s\n", d.name.c_str(), d.isDefault ? "  (default)" : "");
        exitNow = 0;
        return true;
    });
    cli.add(nullptr, "--volume", "DB", "playback volume (default -6)", [&](const char* v) {
        if (!parseSI(v, audioVol)) return bad("bad --volume");
        return true;
    });
    cli.add(nullptr, "--squelch", "DBFS", "mute while the channel power is below this", [&](const char* v) {
        if (!parseSI(v, ap.squelchDb)) return bad("bad --squelch");
        return ap.squelch = true;
    });
    cli.epilogue(
        "Format, rate and center frequency are auto-detected from SigMF metadata,\n"
        "gqrx file names and extensions (.cu8 .cs8 .cs16 .cf32 ...) when possible.\n"
        "\n"
        "mouse:  drag = pan, wheel = zoom (over an axis: zoom that axis only),\n"
        "        right-drag = box zoom, double-click = fit, Ctrl+click spectrum/waterfall = tune channel\n"
        "        right-click the waterfall = export a region (view, channel or a box you drag)\n"
        "        Shift+click a time plot or the waterfall = play audio from there\n"
        "keys:   Left/Right pan, PgUp/PgDn page, +/- zoom, Home/End, A all, T/F markers,\n"
        "        Z zoom to time markers, C channel on/off, B bookmark,\n"
        "        Ctrl+G signal generator, Ctrl+D audio window, Ctrl+E export window\n");

    std::vector<std::string> positional;
    const bool parsed = cli.parse(argc, argv, positional);
    if (showHelp) {
        printf("%s", cli.help("usage: wvt [options] [file]\n\nInteractive waterfall / AM / FM / PM viewer for raw IQ recordings.\n").c_str());
        return 0;
    }
    if (!parsed) return exitNow > 0 ? exitNow : 2;
    if (exitNow >= 0) return exitNow;
    if (std::string err; !txLimitsFromEnv(txc.limits, err)) {
        LOG_ERROR("main", "%s", err.c_str());
        return 2;
    }
    // The configuration file, the environment and the options each only add limits (issue #88).
    {
        TxLimits fileLimits;
        fileLimits.maxGain = cfg.txMaxGainDb;
        for (const auto& [lo, hi] : cfg.txAllow) fileLimits.allow.push_back({lo, hi});
        txc.limits = txLimitsStrictest(txLimitsStrictest(fileLimits, txc.limits), cliLimits);
    }
    if (!positional.empty()) path = positional.back();
    // Windows: the scale of the display (125 %, 150 % ...). macOS (Cocoa):
    // 2 on a Retina display. 1 on X11, where the server gives no usable
    // value, and with no display (--headless).
    const float startDisplayScale = headless ? 1.f : NativeWindow::systemScale();
    if (!scaleGiven) {
        const float ds = startDisplayScale;
        if (ds > 1.01f) {
            scale = ds;
            if (!sizeGiven && cfg.uiWidth == WvtConfig{}.uiWidth && cfg.uiHeight == WvtConfig{}.uiHeight) {
                winW = (int)std::lround(winW * ds);
                winH = (int)std::lround(winH * ds);
            }
        }
    }
    scale = std::clamp(scale, 0.5f, 4.f);
    if (!writeConfig.empty()) {
        // The file's values over the defaults; not the environment or the options.
        const std::string text = configFileText(cfg);
        if (writeConfig == "-") {
            fputs(text.c_str(), stdout);
            return 0;
        }
        const std::string out = writeConfig == kWriteConfigDefault
                                    ? configJoin(cfgDir.path.empty() ? configHomeDir() : cfgDir.path, "wvt.conf")
                                    : expandHome(writeConfig);
        if (os::exists(out) && !forceWrite) {
            LOG_ERROR("config", "%s exists; add --force to replace it", out.c_str());
            return 2;
        }
        std::string err;
        if (const std::string dir = os::dirPart(out); !dir.empty() && !makeDirs(dir, err)) {
            LOG_ERROR("config", "%s", err.c_str());
            return 1;
        }
        FILE* f = os::openFile(out, "w");
        bool ok = f && fputs(text.c_str(), f) >= 0;
        if (f && fclose(f) != 0) ok = false;
        if (!ok) {
            LOG_ERROR("config", "cannot write %s", out.c_str());
            return 1;
        }
        logStatus("config", "wrote %s", out.c_str());
        return 0;
    }
    if (showConfig) {
        // The values in effect, and where each came from: an option, the environment, the file or the default.
        std::map<std::string, std::string> from;
        auto given = [&](const char* opt) {
            const std::string o = opt;
            return std::any_of(cmdLine.begin() + 1, cmdLine.end(), [&](const std::string& a) { return a == o || a.rfind(o + "=", 0) == 0; });
        };
        auto source = [&](const char* key, const char* env, const char* opt) {
            if (opt && given(opt)) from[key] = opt;
            else if (const char* e = env ? envVar(env) : nullptr; e && *e) from[key] = std::string("$") + env;
        };
        WvtConfig eff = cfg;
        eff.uiScale = scale;
        eff.uiWidth = winW;
        eff.uiHeight = winH;
        eff.gpu = gpuModeName(gpuMode);
        eff.gpuDevice = gpuDevice;
        eff.logFolder = lc.dir;
        if (const char* e = envVar("WVT_LOG_DIR"); lc.dir.empty() && e && *e) eff.logFolder = e;
        eff.recordingContainer = rc.container;
        eff.recordingCf32 = rc.cf32;
        eff.recordingMaxSeconds = rc.maxSeconds;
        if (haveRecordFormat) eff.siggenContainer = rc.container;
        eff.blue = rc.blue;
        eff.siggenSample = gc.fmt;
        eff.exportBandCi16 = extractCi16;
        eff.zmqTtl = pubCfg.ttl;
        eff.publishFormat = pubCfg.format;
        eff.txMaxGainDb = txc.limits.maxGain;
        eff.txAllow.clear();
        for (const TxBand& b : txc.limits.allow) eff.txAllow.emplace_back(b.lo, b.hi);
        eff.txNone = txc.limits.none;
        source("ui.scale", "WVT_SCALE", "--scale");
        source("ui.geometry", nullptr, "--geometry");
        source("gpu", "WVT_GPU", "--gpu");
        source("gpu.device", nullptr, "--gpu-device");
        source("log.folder", "WVT_LOG_DIR", "--log-dir");
        source("recording.format", nullptr, "--record-format");
        source("recording.sample", nullptr, "--record-sample");
        source("recording.max_seconds", nullptr, "--record-duration");
        source("siggen.format", nullptr, "--record-format");
        source("blue.type", nullptr, "--blue-type");
        source("blue.frame_size", nullptr, "--blue-frame");
        source("siggen.sample", nullptr, "--gen-sample");
        source("export.band_sample", nullptr, "--extract-format");
        source("zmq.ttl", nullptr, "--publish-ttl");
        source("publish.format", nullptr, "--publish-format");
        for (const char* k : {"tx.max_gain_db", "tx.allow"}) {
            const bool tx = std::string(k) == "tx.allow";
            const bool env = envVar(tx ? "WVT_TX_ALLOW" : "WVT_TX_MAX_GAIN") && *envVar(tx ? "WVT_TX_ALLOW" : "WVT_TX_MAX_GAIN");
            if (env || given(tx ? "--tx-allow" : "--tx-max-gain")) from[k] = "the strictest of the file, the environment and the options";
        }
        printf("# config folder: %s\n", cfgDir.path.empty() ? "none" : (cfgDir.path + " (" + cfgDir.why + ")").c_str());
        if (const std::string note = configUnusedNote(cfgDir); !note.empty()) printf("# %s\n", note.c_str());
        printf("# configuration file: %s\n", noConfig ? "none (--no-config)" : cfgFile.empty() ? "none" : cfgFile.c_str());
        fputs(configShowText(eff, from).c_str(), stdout);
        return 0;
    }
    if (ov.haveFc) gp.fc = txc.fc = ov.fc;
    if (ov.haveRate) gp.rate = ov.rate;
    if (haveSweep && gp.mode != GenMode::CW && gp.mode != GenMode::Pulsed) {
        LOG_ERROR("main", "the sweep options need --gen cw or --gen pulsed");
        return 2;
    }
    if (!chainFile.empty() || !chainAdds.empty()) {
        if (haveSweep || !playFile.empty()) {
            LOG_ERROR("main", "--chain and --chain-add can't be combined with --play or a sweep");
            return 2;
        }
        gp.mode = GenMode::Chain;
        if (!chainFile.empty()) {
            std::string err;
            const WaveformParams before = gp;
            if (!loadChain(chainFile, gp, err)) {
                LOG_ERROR("main", "%s", err.c_str());
                return 2;
            }
            if (ov.haveRate) gp.rate = before.rate;
            if (ov.haveFc) gp.fc = before.fc;
        }
        for (const std::string& spec : chainAdds) {
            // PATH[@OFFSET][:N]
            std::string path = spec;
            int reps = 1;
            const size_t x = path.find_last_of(':');
            if (x != std::string::npos && x + 1 < path.size() &&
                path.find_first_not_of("0123456789", x + 1) == std::string::npos) {
                char* end = nullptr;
                errno = 0;
                const long n = strtol(path.c_str() + x + 1, &end, 10);
                if (errno == ERANGE || n < 1 || n > INT_MAX) {
                    LOG_ERROR("main", "--chain-add: the repeat count N in PATH:N must be a whole number from 1 to %d (got '%s')",
                              INT_MAX, path.c_str() + x + 1);
                    return 2;
                }
                reps = (int)n;
                path.erase(x);
            }
            const size_t at = path.find_last_of('@');
            double off = 0;
            const bool haveOff = at != std::string::npos;
            if (haveOff) {
                if (!parseSI(path.substr(at + 1).c_str(), off)) {
                    LOG_ERROR("main", "--chain-add wants PATH[@OFFSET][:N], e.g. b13.sigmf-meta@250k:3");
                    return 2;
                }
                path.erase(at);
            }
            if (gp.chain.empty()) {  // the first recording sets the rate and center unless -r / -c do
                const FileMetaGuess g = guessMeta(expandHome(path));
                if (!ov.haveRate && g.haveRate) gp.rate = g.rate;
                if (!ov.haveFc && g.haveFc) gp.fc = g.fc;
            }
            if (std::string err; !metaReadable(guessMeta(expandHome(path)), err)) {
                LOG_ERROR("main", "--chain-add: %s", err.c_str());
                return 2;
            }
            std::string note;
            ChainItem c = makeChainItem(path, gp, &note);
            if (haveOff) c.offset = off;
            c.repeats = reps;
            LOG_INFO("main", "chain item %zu: %s (%s)", gp.chain.size() + 1, c.path.c_str(), note.c_str());
            gp.chain.push_back(c);
        }
        if (chainLoops >= 0) gp.chainLoops = chainLoops;
        txc.fc = gp.fc;
    }
    if (!playFile.empty()) {
        // Plays as recorded unless -r / -c / --offset say otherwise.
        const FileMetaGuess g = guessMeta(expandHome(playFile));
        if (std::string err; !ov.haveFmt && !metaReadable(g, err)) {
            LOG_ERROR("main", "--play: %s; -f FMT reads it anyway", err.c_str());
            return 2;
        }
        gp.playPath = g.dataPath;
        applyMeta(g, gp.playFp);
        if (ov.haveFmt) { gp.playFp.fmt = ov.fmt; gp.playFp.bigEndian = ov.bigEndian; }
        if (ov.header >= 0) gp.playFp.headerBytes = ov.header;
        gp.playFp.swapIQ = ov.swapIQ;
        gp.playRate = playRate > 0 ? playRate : g.haveRate ? g.rate : 0;
        if (!ov.haveRate && gp.playRate > 0) gp.rate = gp.playRate;
        if (!ov.haveFc && g.haveFc) gp.fc = txc.fc = g.fc;
        if (!haveOffset) gp.offset = 0;
    }
    if (haveGenOut || haveTx) {
        if (haveGenOut && haveTx) {
            LOG_ERROR("main", "use either --gen-out or --tx");
            return 2;
        }
        ParamCheck chk = checkParams(gp);
        for (const auto& w : chk.warnings) LOG_WARN("main", "%s", w.c_str());
        if (!chk.ok()) {
            for (const auto& e : chk.errors) LOG_ERROR("main", "%s", e.c_str());
            return 2;
        }
        if (haveGenOut) {
            gc.rec.container = haveRecordFormat ? rc.container : cfg.siggenContainer;
            gc.rec.blue = rc.blue;
            gc.seconds = genSeconds > 0 ? genSeconds : 1;
            if (gc.pulses > 0 && gp.mode == GenMode::CW && !gp.sweeping()) {
                LOG_ERROR("main", "--gen-pulses needs --gen pulsed, --play, a chain or a sweep");
                return 2;
            }
            return runGenFile(gp, gc);
        }
        txc.rate = gp.rate;
        txc.fc = gp.fc;
        if (txc.driver == "skiq" && dev.extRef && txc.ref.empty()) txc.ref = "external";  // --ext-ref
        if (const int rc = confirmTx(gp, txc, genSeconds, txDryRun, txConfirm); rc != 0) return std::max(rc, 0);
        return runTx(gp, txc, genSeconds);
    }
    // --no-gui --record without --device records from the configuration file's sdr.default.
    if (!haveDevice && noGui && (haveRecord || havePublish) && !cfg.sdrDefault.empty()) {
        // Scan only the driver that sdr.default names (UHD probes the network).
        const char* only = configSdrDriver(cfg.sdrDefault);
        for (const SdrProfile& p : cfg.sdrs)
            if (!only && std::to_string(p.index) == cfg.sdrDefault) only = configSdrDriver(p.type);
        const auto devices = enumerateDevices(only ? only : "");
        if (const int i = configDefaultDevice(cfg, devices); i >= 0) {
            dev.driver = devices[(size_t)i].driver;
            dev.args = devices[(size_t)i].args;
            haveDevice = true;
            LOG_INFO("config", "sdr.default %s: %s", cfg.sdrDefault.c_str(), devices[(size_t)i].label.c_str());
        } else {
            LOG_WARN("config", "sdr.default %s: no such device found", cfg.sdrDefault.c_str());
        }
    }
    // The publisher's format (issue #101) and its address, checked here for a clear message.
    if (havePubFormat && !havePublish) {
        LOG_ERROR("main", "--publish-format is for --publish");
        return 2;
    }
    StreamFormat pubFmt;
    if (havePublish) {
        std::string err;
        FormatEndpoint ep;
        if (!resolveStreamFormat(pubCfg.format, pubFmt, err) || !checkPublishFormat(pubFmt, err)) {
            LOG_ERROR("main", "%s%s", err.c_str(), havePubFormat ? "" : " (publish.format in the configuration file)");
            return 2;
        }
        if (!publishEndpoint(pubFmt, pubCfg.address, ep, err)) {
            LOG_ERROR("main", "--publish: %s", err.c_str());
            return 2;
        }
    }
    if (haveZmqFormat && !(haveDevice && dev.driver == "zmq")) {
        LOG_ERROR("main", "--zmq-format is for --device zmq");
        return 2;
    }
    if (!haveZmqFormat) dev.format = cfg.zmqFormat;
    // A zmq stream (issue #96) has the tuning of its source.
    if (haveDevice && dev.driver == "zmq") {
        // The message format (issue #101), checked here for a clear message.
        StreamFormat fmt;
        std::string err;
        if (!resolveStreamFormat(dev.format, fmt, err)) {
            LOG_ERROR("main", "%s%s", err.c_str(), haveZmqFormat ? "" : " (zmq.format in the configuration file)");
            return 2;
        }
        LOG_INFO("main", "ZMQ format %s: %s", fmt.id.c_str(), streamFormatSummary(fmt).c_str());
        // zmq.address is the address of the built-in format; a format file has its own.
        const bool builtin = isBuiltinFormatId(dev.format);
        if (dev.args.empty() && builtin) dev.args = cfg.zmqAddress;  // empty: this computer's address
        FormatEndpoint ep;
        if (!formatEndpoint(fmt, dev.args, ep, err)) {
            LOG_ERROR("main", "--device zmq: %s", err.c_str());
            return 2;
        }
        if (ov.haveFc || ov.haveRate || !devGiven.empty()) {
            LOG_ERROR("main", "--device zmq takes the frequency, rate and gain from the source: "
                              "drop -c, -r, --gain and the other device options");
            return 2;
        }
        if (havePublish && publishReachesSubscriber(fmt, dev.args, pubFmt, pubCfg.address)) {
            LOG_ERROR("main", "--publish %s would send the stream back to this wvt (--device zmq receives on %s)",
                      pubCfg.address.c_str(), ep.text.c_str());
            return 2;
        }
    }
    // The configuration file's profile for the device; the options win over it.
    bool profileRate = false, profileGain = false;
    if (haveDevice && dev.driver != "siggen") {
        DeviceInfo info{dev.driver, dev.args, "", "", ""};
        const bool anyFor = std::any_of(cfg.sdrs.begin(), cfg.sdrs.end(), [&](const SdrProfile& p) {
            const char* d = configSdrDriver(p.type);
            return d && dev.driver == d;
        });
        // A profile for a model or a serial needs what the scan knows.
        if (anyFor)
            for (const auto& d : enumerateDevices(dev.driver))
                if (configSameDevice(d, dev.driver, dev.args)) {
                    info = d;
                    break;
                }
        if (const SdrProfile* p = anyFor ? configProfileFor(cfg, info) : nullptr) {
            std::vector<std::string> keep = devGiven;
            if (ov.haveFc) keep.emplace_back("fc");
            if (ov.haveRate) keep.emplace_back("rate");
            configApplyProfile(*p, dev, keep);
            profileRate = p->rate && !ov.haveRate;
            profileGain = !haveGain && (dev.driver == "bb" ? p->refLevelDbm.has_value() : p->gainDb.has_value());
            LOG_INFO("config", "using sdr.%d (%s) for %s", p->index, p->type.c_str(),
                     info.label.empty() ? (dev.driver + (dev.args.empty() ? "" : ":" + dev.args)).c_str() : info.label.c_str());
        }
    }
    if (haveDevice) {
        if (ov.haveFc) dev.fc = ov.fc;
        else if (dev.driver == "siggen" && haveGen) dev.fc = gp.fc;  // the loopback listens where the generator plays
        if (ov.haveRate) dev.rate = ov.rate;
        else if (!profileRate && (dev.driver == "uhd" || dev.driver == "bb" || dev.driver == "skiq")) dev.rate = 10e6;
        if (dev.driver == "bb") {
            // The BB60 has a reference level, not a gain, and no AGC.
            if (dev.agc) {
                LOG_ERROR("main", "the BB60 has no automatic gain: use --ref-level DBM");
                return 2;
            }
            if (!haveGain && !profileGain) dev.gain = -20;
            const double snapped = snapSampleRate("bb", dev.rate);
            if (std::fabs(snapped - dev.rate) > 1)
                LOG_WARN("main", "BB60 rate %s: using %s (40 MS/s divided by a power of 2)",
                         fmtSI(dev.rate, "S/s", 6).c_str(), fmtSI(snapped, "S/s", 6).c_str());
            dev.rate = snapped;
        }
        else if (dev.driver == "siggen" && haveGen) dev.rate = gp.rate;
    }
    // The audio channel: --chan, or the mode's default width at 0 Hz.
    ap.bw = haveChan ? chanBw : audioModeDefaultBw((AudioMode)ap.mode);
    ap.offset = haveChan ? chanOff : 0;
    if (ap.mode == (int)AudioMode::WFM) ap.deemph = (int)Deemphasis::Us75;
    if (!analyzeOut.empty()) {
        if (!haveAnalyze || path.empty()) {
            LOG_ERROR("main", "--analyze-out needs --analyze KIND and a file");
            return 2;
        }
        if (analyzeAnnotate && analyzeKind != AnaKind::Detect) {
            LOG_ERROR("main", "--analyze-annotate needs --analyze detect");
            return 2;
        }
        const bool json = analyzeFormat.empty() ? analyzeOut.ends_with(".json") : analyzeFormat == "json";
        return runAnalyze(path, ov, seg0, seg1, haveView, view0, view1, haveChan, chanOff, chanBw, analyzeKind,
                          analyzeOpts, analyzeOut, json, analyzeAnnotate, gpuMode, gpuDevice);
    }
    if (!analyzeFormat.empty()) {
        LOG_ERROR("main", "--analyze-format needs --analyze-out");
        return 2;
    }
    if (!extractOut.empty()) {
        if (path.empty()) {
            LOG_ERROR("main", "--extract-out needs a file");
            return 2;
        }
        return runExtract(path, ov, seg0, seg1, haveExtract, extract0, extract1, haveExtractBand, extractLo, extractHi,
                          extractCi16, rc.container, rc.blue, extractOverwrite, extractOut, suppressPath);
    }
    if (haveExtract || haveExtractBand) {
        LOG_ERROR("main", "--extract and --extract-band need --extract-out");
        return 2;
    }
    if (havePublish && !haveDevice) {
        LOG_ERROR("main", "--publish needs --device");
        return 2;
    }
    if (havePublish && !audioOut.empty()) {
        LOG_ERROR("main", "--publish does not go with --audio-out");
        return 2;
    }
    if (!audioOut.empty()) {
        if (haveDevice) return runAudioLive(dev, ap, audioOut, rc.maxSeconds);
        if (path.empty()) {
            LOG_ERROR("main", "--audio-out needs a file or --device");
            return 2;
        }
        return runAudioExport(path, ov, haveView, view0, view1, seg0, seg1, ap, audioOut);
    }
    if ((haveRecord || noGui) && !haveDevice) {
        LOG_ERROR("main", "recording needs --device");
        return 2;
    }
    if (recordOnSignal && !haveRecord) {
        LOG_ERROR("main", "--record-on-signal needs --record PREFIX");
        return 2;
    }
    if (identifyOn && (haveDevice || path.empty())) {
        LOG_ERROR("main", "--identify needs a recording");
        return 2;
    }
    if ((liveDetect && (!haveDevice || noGui)) || (haveSignalOpt && !liveDetect && !recordOnSignal)) {
        LOG_ERROR("main", liveDetect ? "--live-detect needs --device and a window"
                                     : "--signal-opt needs --live-detect or --record-on-signal");
        return 2;
    }
    if (noGui) {
        if (!haveRecord && !havePublish) {
            LOG_ERROR("main", "--no-gui needs --record or --publish");
            return 2;
        }
        const double half = haveChan ? chanBw / 2 : dev.rate, off = haveChan ? chanOff : 0;
        return runHeadless(dev, haveRecord ? &rc : nullptr, havePublish ? &pubCfg : nullptr,
                           recordOnSignal ? &liveSig : nullptr, off - half, off + half);
    }
    // Nobody can see or close a window in memory: it must end by itself.
    if (headless && shotPath.empty() && sessionOut.empty()) {
        LOG_ERROR("main", "--headless needs --screenshot or --session-out");
        return 2;
    }

    {
        std::string gpuErr;
        if (!gpuInit(gpuMode, gpuDevice, gpuErr)) {
            LOG_ERROR("gpu", "%s", gpuErr.c_str());
            return 1;
        }
    }

    IMGUI_CHECKVERSION();
    ImGui::CreateContext();
    ImPlot::CreateContext();
    ImGuiIO& io = ImGui::GetIO();
    io.IniFilename = nullptr;
    io.ConfigFlags |= ImGuiConfigFlags_NavEnableKeyboard;
    io.ConfigWindowsMoveFromTitleBarOnly = true;
    // The font and the style for a UI scale. Again when the window moves to a
    // display with another scale (macOS: a Retina display and an external one).
    auto setUiScale = [&](float s) {
        ImFontConfig fc;
        fc.FontDataOwnedByAtlas = false;
        fc.OversampleH = 2;
        io.Fonts->Clear();
        io.Fonts->AddFontFromMemoryTTF((void*)g_embedded_font, (int)g_embedded_font_size, std::round(15.f * s), &fc);
        SetupStyle(s);
        ImPlot::GetStyle().Use24HourClock = true;
    };
    setUiScale(scale);

    // Started from Explorer: close the console window that Windows opened for wvt.
    os::releaseOwnConsole();
    PlatformWindow win;
    std::string err;
    if (!win.create("wvt - IQ waveform viewer", winW, winH, software, err, headless)) {
        LOG_ERROR("main", "%s", err.c_str());
        return 1;
    }
    LOG_INFO("main", "window %dx%d, scale %.2f, %s renderer", winW, winH, scale, win.rendererName());

    // A picture or a session from the command line shows the panes in the main window.
    if (shotPath.empty() && sessionOut.empty()) win.enablePaneWindows();

    int exitCode = 0;
    {
        App app(win, cfg);
        app.setTxLimits(txc.limits);
        if (haveGen || openGen) app.openSigGen(haveGen ? &gp : nullptr);
        if (haveDevice) {
            LOG_INFO("main", "starting device %s%s%s", dev.driver.c_str(), dev.args.empty() ? "" : ":", dev.args.c_str());
            // App logs the reason when these fail.
            if (app.startDevice(dev)) {
                if (haveChan) app.setChannel(chanOff, chanBw);
                if (recordOnSignal || liveDetect) app.detectLive(liveSig, haveChan, recordOnSignal ? &rc : nullptr);
                if (haveRecord && !recordOnSignal) app.startRecording(rc);
                if (havePublish) app.startPublishing(pubCfg);
            }
        } else if (!path.empty()) {
            LOG_INFO("main", "opening %s", path.c_str());
            if (haveSeg) app.setSegment(seg0, seg1);
            app.openFile(path, ov);  // logs the reason on failure
            if (haveView) app.setView(view0, view1);
            if (haveChan) app.setChannel(chanOff, chanBw);
            if (openExportWin) app.openExport();
            if (!suppressPath.empty()) {
                DetectParams d;
                SuppressRules r;
                SuppressParams p;
                std::string serr;
                if (loadSuppression(suppressPath, d, r, p, serr)) app.openSuppression(d, r, p);
                else LOG_ERROR("main", "--suppress: %s", serr.c_str());
            }
            if (haveAnalyze) {
                std::string aerr;
                if (!app.setAnalysisOptions(analyzeOpts, aerr)) LOG_ERROR("main", "--analyze-opt: %s", aerr.c_str());
                app.openAnalysis((int)analyzeKind);
            }
            if (identifyOn) app.identifyView();
        }
        if (haveAudio) {
            if (haveDevice && haveChan) app.setChannel(chanOff, chanBw);
            app.setAudioOutput(audioDevice, audioVol);
            app.openAudio(&ap, haveDevice || !path.empty());
        }

        // The display scale that the UI scale was made for (main.cpp before the
        // window): a change scales the UI by the ratio, so that it keeps its
        // size on the screen, also with --scale.
        float uiDisplayScale = startDisplayScale;
        auto lastActivity = std::chrono::steady_clock::now();
        int frame = 0, idleFrames = 0, viewports = 1;
        for (;;) {
            auto now = std::chrono::steady_clock::now();
            bool active = app.busy() || app.audioBusy() || now - lastActivity < std::chrono::milliseconds(600) ||
                          !shotPath.empty() || !sessionOut.empty();
            if (!win.pumpEvents(active ? 1.0 / 60.0 : 0.5) || app.quitRequested()) break;
            filedlg::pump();  // macOS: the Cocoa events a file dialog leaves queued
            // macOS: a file from Finder (Open With) or dropped on the Dock icon.
            for (const std::string& p : win.takeOpenRequests()) {
                LOG_INFO("main", "opening %s (from Finder)", p.c_str());
                app.openFile(p);
                lastActivity = now;
            }
            // Any input (or worker wake-up) keeps the loop running at frame rate for a moment.
            if (io.MouseDelta.x != 0 || io.MouseDelta.y != 0 || io.MouseWheel != 0 || ImGui::IsAnyItemActive() ||
                io.InputQueueCharacters.Size > 0 || ImGui::IsAnyMouseDown())
                lastActivity = now;
            if (app.busy() || app.audioBusy()) lastActivity = now;
            // A pane window opens, closes, moves or gets a new size in a few frames.
            const auto& vps = GImGui->Viewports;
            if (vps.Size != viewports) lastActivity = now;
            viewports = vps.Size;
            for (const ImGuiViewportP* v : vps)
                if (v->PlatformRequestMove || v->PlatformRequestResize || v->PlatformRequestClose) lastActivity = now;
            if (const float ds = win.displayScale(); ds > 0 && std::fabs(ds - uiDisplayScale) > 0.01f) {
                const float r = ds / uiDisplayScale;
                const float ns = std::clamp(scale * r, 0.5f, 4.f);
                LOG_INFO("main", "display scale %.2f to %.2f: UI scale %.2f to %.2f", uiDisplayScale, ds, scale, ns);
                setUiScale(ns);
                win.rebuildFonts();
                scaleImGuiWindows(ns / scale);
                scale = ns;
                uiDisplayScale = ds;
                lastActivity = now;
            }
            win.newFrame();
            ImGui::NewFrame();
            app.frame();
            ImGui::Render();
            win.render(ImGui::GetDrawData(), ImVec4(0.06f, 0.06f, 0.07f, 1.f));
            app.afterRender();
            ++frame;
            if (!shotPath.empty() || !sessionOut.empty()) {
                idleFrames = app.busy() ? 0 : idleFrames + 1;
                // A live stream is never idle: wait until the waterfall has some history.
                bool ready = app.isLive() ? app.liveRowsReceived() >= 90 : (frame > 20 && idleFrames > 10);
                if ((haveGen || openGen) && !app.sigGenPreviewReady()) ready = false;
                if (ready || frame > 3000) {
                    if (!shotPath.empty()) {
                        bool ok = win.screenshot(shotPath);
                        if (ok) logStatus("main", "screenshot %s written", shotPath.c_str());
                        else LOG_ERROR("main", "screenshot %s FAILED", shotPath.c_str());
                    }
                    if (!sessionOut.empty()) {
                        std::string err;
                        if (app.saveSession(sessionOut, false, err)) {
                            logStatus("main", "session %s written", sessionOut.c_str());
                        } else {
                            LOG_ERROR("main", "session not written: %s", err.c_str());
                            exitCode = 1;
                        }
                    }
                    break;
                }
            }
        }
    }
    LOG_INFO("main", "window closed, exiting");
    ImPlot::DestroyContext();
    // Window owns the GL backend; destroy it before the ImGui context.
    return exitCode;
}
