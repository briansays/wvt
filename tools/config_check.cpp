// Configuration file self-test (issue #88): comments, quotes, "#" in values,
// numbers in base units and the refused SI suffixes, "~", unknown keys and
// bad values with their line numbers, duplicates, SDR profiles, sdr.default,
// and the file search order.

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

#include "app/config.h"
#include "net/stream_tcp.h"
#include "common/paths.h"
#include "common/os.h"

namespace {
int failures = 0;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}

// The home folder for the config folder rules: $HOME, and on Windows also
// %APPDATA%, so that the user config folder is <home>/.config/wvt there too.
void setHome(const std::string& home) {
    os::setEnv("HOME", home);
#ifdef _WIN32
    os::setEnv("APPDATA", home + "/.config");
#endif
}

struct Parsed {
    WvtConfig cfg;
    std::vector<std::string> warnings;
};

Parsed parse(const std::string& text) {
    Parsed p;
    parseConfig(text, "t.conf", p.cfg, p.warnings);
    return p;
}

// True when one warning contains all of the parts.
bool warned(const Parsed& p, const std::vector<std::string>& parts) {
    for (const auto& w : p.warnings) {
        bool all = true;
        for (const auto& s : parts) all = all && w.find(s) != std::string::npos;
        if (all) return true;
    }
    return false;
}

std::string list(const Parsed& p) {
    std::string s;
    for (const auto& w : p.warnings) s += "\n         " + w;
    return s;
}

// The example of docs/design/config-file-plan.md §5.
const char* kExample = R"(# wvt configuration file (issue #88)
recording.folder  = ~/wvt/recordings/
recording.name    = wvt                  # file names: <name>_<date>_<time>_<fc>_<rate>
snapshot.folder   = ~/wvt/snapshots/
siggen.folder     = ~/wvt/siggen/
siggen.name       = siggen
audio.folder      = ~/wvt/audio/
recording.format  = sigmf                # sigmf | raw
recording.sample  = native
recording.max_seconds = 0
siggen.format     = sigmf
siggen.sample     = cf32
export.band_sample = cf32
fft.size          = 1024
fft.window        = blackman-harris
fft.overlap_pct   = 50
display.colormap  = viridis
# display.db_min  = auto
live.fft_size     = 2048
live.window       = blackman-harris
live.avg          = auto
live.rows_per_sec = 30
live.max_columns  = 2048
live.history_rows = 600
gpu               = auto
ui.scale          = 1
ui.geometry       = 1600x950
# tx.allow        = 902e6:928e6, 2.4e9:2.5e9
sdr.default = b205
sdr.0.type          = b205
sdr.0.fc            = 100e6
sdr.0.rate          = 61.44e6
sdr.0.gain_db       = 0
sdr.0.agc           = off
sdr.0.port          = TX/RX              # USRP antenna: TX/RX | RX2
sdr.0.bandwidth     = auto
sdr.0.ref           = internal
sdr.1.type          = x310
sdr.1.serial        = 31F4A2C
sdr.1.args          = "addr=192.168.40.2"
sdr.1.channel       = 1
sdr.1.fc            = 2.45e9
sdr.1.rate          = 50e6
sdr.1.gain_db       = 20
sdr.1.port          = RX2
sdr.1.ref           = external
sdr.2.type          = bb60
sdr.2.fc            = 1.09e9
sdr.2.rate          = 40e6
sdr.2.ref_level_dbm = -20
sdr.2.atten         = auto
sdr.2.amp           = auto
sdr.2.bandwidth     = 27e6
sdr.2.ext_ref       = off
sdr.3.type          = x4
sdr.3.serial        = 8N2Y
sdr.3.fc            = 3.5e9
sdr.3.rate          = 61.44e6
sdr.3.gain_db       = 10
sdr.3.port          = J1
sdr.4.type            = rtlsdr
sdr.4.fc              = 7.1e6
sdr.4.rate            = 2.4e6
sdr.4.agc             = on
sdr.4.direct_sampling = q
sdr.4.bias_tee        = off
sdr.4.ppm             = 0
)";
}  // namespace

int main() {
    printf("defaults\n");
    {
        const Parsed p = parse("");
        const WvtConfig d;
        check(p.warnings.empty() && p.cfg.sdrs.empty() && p.cfg.origin.empty(), "an empty file sets nothing");
        check(d.recordingFolder == "~/wvt-recordings/" && d.recordingName == "wvt" && d.fftSize == 1024 &&
                  d.fftWindow == WindowType::BlackmanHarris && d.fftOverlapPct == 50 && d.liveFftSize == 2048 &&
                  d.liveAvg == 0 && d.liveRowsPerSec == 30 && d.liveMaxColumns == 2048 && d.liveHistoryRows == 600 && !d.liveDensity && d.liveDensityDecay == 2 &&
                  d.recordingContainer == FileContainer::SigMF && !d.recordingCf32 && d.siggenSample == SampleFormat::CF32 && d.gpu == "auto" &&
                  d.uiWidth == 1600 && d.uiHeight == 950 && std::isnan(d.txMaxGainDb),
              "the defaults are wvt's built-in values");
    }

    printf("the example file\n");
    {
        const Parsed p = parse(kExample);
        check(p.warnings.empty(), "no warnings" + list(p));
        const WvtConfig& c = p.cfg;
        check(c.recordingFolder == "~/wvt/recordings/" && c.snapshotFolder == "~/wvt/snapshots/" &&
                  c.siggenFolder == "~/wvt/siggen/" && c.audioFolder == "~/wvt/audio/",
              "the folders, as written");
        check(c.sdrDefault == "b205" && c.sdrs.size() == 5, "sdr.default and 5 profiles");
        if (c.sdrs.size() == 5) {
            const SdrProfile &b = c.sdrs[0], &x = c.sdrs[1], &bb = c.sdrs[2], &k = c.sdrs[3], &r = c.sdrs[4];
            check(b.type == "b205" && b.fc == 100e6 && b.rate == 61.44e6 && b.gainDb == 0.0 && b.agc == false &&
                      b.port == std::string("TX/RX") && b.bandwidth == 0.0 && b.ref == std::string("internal"),
                  "B205: fc, rate 61.44e6, gain, agc, port TX/RX, bandwidth auto, ref");
            check(x.serial == "31F4A2C" && x.args == "addr=192.168.40.2" && x.channel == 1 && x.fc == 2.45e9,
                  "X310: serial, quoted args, channel, fc");
            check(bb.refLevelDbm == -20.0 && bb.atten == -1 && bb.amp == -1 && bb.bandwidth == 27e6 && bb.extRef == false,
                  "BB60: ref level, atten and amp auto, bandwidth, ext_ref");
            check(k.type == "x4" && k.serial == "8N2Y", "Sidekiq X4: by serial");
            check(r.directSampling == 2 && r.agc == true && r.biasTee == false && r.ppm == 0, "RTL-SDR: direct sampling q");
            check(!b.channel && !b.ppm, "fields that are not set stay unset");
        }
        check(c.origin.count("sdr.0.rate") && c.origin.at("sdr.0.rate") == "t.conf:32", "origin: file and line");
    }

    printf("lines and comments\n");
    {
        const Parsed p = parse("  # comment\n\n   \t\nfft.size = 2048 # trailing\nsdr.0.type = x4\nsdr.0.args = skiq#0\r\n");
        check(p.warnings.empty() && p.cfg.fftSize == 2048, "comment lines, blank lines, a trailing comment" + list(p));
        check(!p.cfg.sdrs.empty() && p.cfg.sdrs[0].args == "skiq#0", "'#' without a space before it is text; CRLF ends");
        const Parsed q = parse("FFT.Size = 512\nsdr.0.type = X4\n");
        check(q.cfg.fftSize == 512 && !q.cfg.sdrs.empty() && q.cfg.sdrs[0].type == "x4", "keys and types in any case");
        const Parsed e = parse("fft.size = \nrecording.name = \"a \\\"b\\\"\"\nsiggen.name = \"open\nfoo\n= 3\n");
        check(warned(e, {"t.conf:1:", "fft.size"}), "line 1: an empty value is a bad value" + list(e));
        check(e.cfg.recordingName == "a \"b\"", "\\\" in quotes");
        check(warned(e, {"t.conf:3:", "quote is not closed"}), "line 3: an open quote");
        check(warned(e, {"t.conf:4:", "expected key = value"}), "line 4: no '='");
        check(warned(e, {"t.conf:5:", "without a key"}), "line 5: no key");
        const Parsed t = parse("recording.name = \"x\" y\n");
        check(warned(t, {"after the closing quote"}) && t.cfg.recordingName == "wvt", "text after a closing quote");
    }

    printf("numbers\n");
    {
        double v = 0;
        std::string hint;
        check(parseConfigNumber("61.44e6", v, hint) && v == 61.44e6, "61.44e6");
        check(parseConfigNumber("-20", v, hint) && v == -20 && parseConfigNumber(" 2.4E6 ", v, hint) && v == 2.4e6,
              "-20, 2.4E6 with spaces");
        check(!parseConfigNumber("61.44M", v, hint) && hint.find("use 61.44e6") != std::string::npos, "61.44M: use 61.44e6");
        check(!parseConfigNumber("915 MHz", v, hint) && hint.find("use 915e6") != std::string::npos, "915 MHz: use 915e6");
        check(!parseConfigNumber("10m", v, hint) && hint.find("use 10e-3") != std::string::npos, "10m: use 10e-3");
        check(!parseConfigNumber("abc", v, hint) && hint.empty(), "abc: no hint");
        check(!parseConfigNumber("0x10", v, hint) && !parseConfigNumber("inf", v, hint) && !parseConfigNumber("nan", v, hint) &&
                  !parseConfigNumber("", v, hint),
              "hex, inf, nan, empty: refused");
        const Parsed p = parse("sdr.0.type = b205\nsdr.0.rate = 61.44M\n");
        check(warned(p, {"t.conf:2:", "sdr.0.rate", "use 61.44e6"}) && !p.cfg.sdrs[0].rate,
              "a suffix in the file: warning with the hint, not used" + list(p));
        const Parsed r = parse("fft.overlap_pct = 99\nlive.rows_per_sec = 0.5\n");
        check(warned(r, {"t.conf:1:", "0 to 95"}) && warned(r, {"t.conf:2:", "1 to 100"}) && r.cfg.fftOverlapPct == 50,
              "out of range: warning, default kept");
    }

    printf("BLUE files (issue #133)\n");
    {
        const Parsed p = parse("recording.format = blue\nsiggen.format = BLUE\nblue.type = 2000\nblue.frame_size = 4096\n");
        check(p.cfg.recordingContainer == FileContainer::Blue && p.cfg.siggenContainer == FileContainer::Blue,
              "recording.format and siggen.format = blue");
        check(p.cfg.blue.framed && p.cfg.blue.frame == 4096 && p.cfg.blue.type() == 2000, "blue.type 2000, blue.frame_size 4096");
        const Parsed q = parse("blue.type = 3000\nblue.frame_size = 0\n");
        check(warned(q, {"t.conf:1:", "1000, 2000"}) && warned(q, {"t.conf:2:"}) && !q.cfg.blue.framed && q.cfg.blue.frame == 1024,
              "blue.type 3000 and frame size 0: warnings, defaults kept");
    }

    printf("values\n");
    {
        const Parsed p = parse(
            "fft.size = 1000\nlive.fft_size = 4096\nlive.avg = 0\nlive.avg = 16\nfft.window = hann\n"
            "recording.sample = cf32\nrecording.format = raw\nsiggen.sample = ci8\ngpu = maybe\nui.geometry = 800x600\n"
            "ui.geometry = 800\ntx.allow = 902e6:928e6, 2.4e9:2.5e9\ntx.max_gain_db = 30\nrecording.name = a/b\n"
            "display.db_min = auto\ndisplay.db_max = -10\n");
        check(warned(p, {"t.conf:1:", "power of two"}) && p.cfg.fftSize == 1024, "fft.size 1000: not a power of two");
        check(p.cfg.liveFftSize == 4096, "live.fft_size 4096");
        check(warned(p, {"t.conf:3:", "live.avg"}) && p.cfg.liveAvg == 16, "live.avg 0 refused (use auto), 16 taken");
        check(p.cfg.fftWindow == WindowType::Hann && p.cfg.recordingCf32 && p.cfg.recordingContainer == FileContainer::Raw &&
                  p.cfg.siggenSample == SampleFormat::CI8,
              "choices: window, sample, format");
        check(warned(p, {"t.conf:9:", "auto, on, off"}) && p.cfg.gpu == "auto", "gpu = maybe: the choices are listed");
        check(p.cfg.uiWidth == 800 && p.cfg.uiHeight == 600 && warned(p, {"t.conf:11:", "WxH"}), "ui.geometry");
        check(p.cfg.txAllow.size() == 2 && p.cfg.txAllow[1].first == 2.4e9 && p.cfg.txAllow[1].second == 2.5e9 &&
                  p.cfg.txMaxGainDb == 30,
              "tx.allow bands, tx.max_gain_db");
        check(warned(p, {"t.conf:14:", "without '/'"}), "a name with '/'");
        check(std::isnan(p.cfg.dbMin) && p.cfg.dbMax == -10, "db_min auto, db_max -10");
        const Parsed db = parse("display.db_min = -10\ndisplay.db_max = -20\n");
        check(warned(db, {"t.conf:2:", "not below"}) && std::isnan(db.cfg.dbMin) && std::isnan(db.cfg.dbMax),
              "db_min above db_max: both unused");
        const Parsed b = parse("tx.allow = 928e6:902e6\nsdr.0.type=b205\nsdr.0.agc = maybe\n");
        check(warned(b, {"t.conf:1:", "LO:HI"}) && b.cfg.txAllow.empty(), "a band with LO > HI");
        check(warned(b, {"t.conf:3:", "on or off"}), "a bool that is not one" + list(b));
    }

    printf("network stream\n");
    {
        const Parsed d = parse("");
        check(d.cfg.zmqAddress.empty() && d.cfg.zmqTtl == 1, "defaults: no address (this computer's), TTL 1");
        check(d.cfg.zmqFormat.empty(), "default: no zmq.format (the built-in format)");
        const Parsed f = parse("zmq.format = gnuradio_sub_cf32\n");
        check(f.warnings.empty() && f.cfg.zmqFormat == "gnuradio_sub_cf32", "zmq.format" + list(f));
        const Parsed pf = parse("publish.format = raw_pull_ci16\n");
        check(pf.warnings.empty() && pf.cfg.publishFormat == "raw_pull_ci16" && d.cfg.publishFormat.empty(),
              "publish.format (default: the built-in format)" + list(pf));
        const Parsed p = parse("zmq.address = 192.168.1.20:5601\nzmq.ttl = 4\n");
        check(p.warnings.empty() && p.cfg.zmqAddress == "192.168.1.20:5601" && p.cfg.zmqTtl == 4,
              "zmq.address and zmq.ttl" + list(p));
        const Parsed m = parse("zmq.address = \"en0;239.10.0.1\"\n");
        check(m.warnings.empty() && m.cfg.zmqAddress == "en0;239.10.0.1", "a multicast group on an interface" + list(m));
        const Parsed t = parse("zmq.address = sdr-host.local:5601\n");
        check(t.warnings.empty() && t.cfg.zmqAddress == "sdr-host.local:5601", "a host name: the TCP publisher" + list(t));
        const Parsed u = parse("zmq.address = udp://192.168.1.20\n");
        check(u.warnings.empty() && u.cfg.zmqAddress == "udp://192.168.1.20", "udp://: the UDP stream" + list(u));
        check(defaultPublishAddress("sdr-host.local:5601") == "*:5601" && defaultPublishAddress("") == "*:5600" &&
                  defaultPublishAddress("udp://10.0.0.2:7000") == "udp://10.0.0.2:7000" &&
                  defaultPublishAddress("239.1.1.1") == "239.1.1.1",
              "the publisher listens on the port of zmq.address; a UDP address stays");
        const Parsed b = parse("zmq.address = \"a b:5600\"\nzmq.ttl = 0\nzmq.address = 10.0.0.1:99999\n");
        check(warned(b, {"t.conf:1:", "stream address"}) && warned(b, {"t.conf:3:", "stream address"}) &&
                  b.cfg.zmqAddress.empty(),
              "bad addresses: warnings, default kept" + list(b));
        check(warned(b, {"t.conf:2:", "1 to 255"}) && b.cfg.zmqTtl == 1, "zmq.ttl 0: warning, default kept" + list(b));
        std::vector<DeviceInfo> devs = {{"sim", "", "Simulator", "sim", ""}, {"zmq", "192.168.1.5:5600", "ZMQ stream (192.168.1.5:5600)", "zmq", ""}};
        configApplyZmqAddress(d.cfg, devs);
        check(devs[1].args == "192.168.1.5:5600", "no zmq.address: the device list keeps its address");
        configApplyZmqAddress(p.cfg, devs);
        check(devs[1].args == "192.168.1.20:5601" && devs[1].label == "ZMQ stream (192.168.1.20:5601)" && devs[0].args.empty(),
              "zmq.address: the ZMQ stream entry receives there");
    }

    printf("folders\n");
    {
        const Parsed p = parse("recording.folder = ~/rec/\nsnapshot.folder = /data/snaps\nsiggen.folder = rel/dir\n");
        check(p.cfg.recordingFolder == "~/rec/" && p.cfg.snapshotFolder == "/data/snaps", "~/ and / folders");
        check(warned(p, {"t.conf:3:", "not an absolute folder"}) && p.cfg.siggenFolder == "~/wvt-recordings/",
              "a relative folder: warning, default kept");
    }

    printf("keys\n");
    {
        const Parsed p = parse("fft.sise = 2048\nsdr.0.rat = 1e6\nsdr.0.type = b205\nfoo.bar = 1\nsdr.0.type = x310\nsdr.100.type = b205\n");
        check(warned(p, {"t.conf:1:", "unknown key 'fft.sise'", "did you mean 'fft.size'"}), "fft.sise: did you mean fft.size" + list(p));
        check(warned(p, {"t.conf:2:", "did you mean 'sdr.0.rate'"}), "sdr.0.rat: did you mean sdr.0.rate");
        check(warned(p, {"t.conf:4:", "unknown key 'foo.bar'"}) && !warned(p, {"foo.bar", "did you mean"}),
              "foo.bar: unknown, no guess");
        check(warned(p, {"t.conf:5:", "replaces line 3"}) && p.cfg.sdrs[0].type == "x310", "a key set again: the last wins");
        check(warned(p, {"t.conf:6:", "unknown key 'sdr.100.type'"}), "profile indexes 0 to 99");
        const auto names = configKeyNames();
        check(names.size() > 40 && std::find(names.begin(), names.end(), "sdr.N.rate") != names.end(), "configKeyNames");
    }

    printf("SDR profiles\n");
    {
        const Parsed p = parse(
            "sdr.5.type = rtlsdr\nsdr.2.type = b205\nsdr.2.ppm = 3\nsdr.2.direct_sampling = q\nsdr.7.fc = 1e9\n"
            "sdr.3.type = hackrf\nsdr.default = 9\n");
        check(p.cfg.sdrs.size() == 3 && p.cfg.sdrs[0].index == 2 && p.cfg.sdrs[1].index == 5 && p.cfg.sdrs[2].index == 7,
              "profiles sorted by index; a refused type makes no profile" + list(p));
        bool inOrder = true;
        for (size_t i = 1; i < p.warnings.size(); ++i)
            inOrder = inOrder && std::atoi(p.warnings[i - 1].c_str() + 7) <= std::atoi(p.warnings[i].c_str() + 7);
        check(inOrder, "the warnings are in line order");
        check(warned(p, {"t.conf:3:", "sdr.2.ppm does not apply to a b205"}) &&
                  warned(p, {"t.conf:4:", "sdr.2.direct_sampling does not apply"}),
              "RTL-SDR fields on a USRP");
        check(warned(p, {"t.conf:5:", "sdr.7 has no sdr.7.type"}), "a profile without a type");
        check(warned(p, {"t.conf:6:", "unknown type 'hackrf'", "b205"}), "an unknown type lists the types");
        check(warned(p, {"t.conf:7:", "no profile sdr.9"}), "sdr.default: a missing index");
        const Parsed q = parse("sdr.default = x9\n");
        check(warned(q, {"t.conf:1:", "not a profile index or an SDR type"}), "sdr.default: neither");
        const Parsed r = parse("sdr.default = bb60\n");
        check(r.warnings.empty(), "sdr.default: a type without a profile is fine");
        check(configSdrDriver("B205") && std::string(configSdrDriver("B205")) == "uhd" &&
                  std::string(configSdrDriver("x4")) == "skiq" && std::string(configSdrDriver("bb60")) == "bb" &&
                  !configSdrDriver("hackrf"),
              "type -> driver");
    }

    printf("the file\n");
    {
        WvtConfig c;
        std::vector<std::string> w;
        std::string err;
        check(!loadConfigFile("/nonexistent/wvt.conf", c, w, err) && !err.empty(), "a missing file: false, err");
        const std::string path = os::tempDir() + "/wvt_config_check_" + std::to_string(os::processId()) + ".conf";
        if (FILE* f = os::openFile(path, "w")) {
            fputs("fft.size = 4096\nbad line\n", f);
            fclose(f);
        }
        const bool ok = loadConfigFile(path, c, w, err);
        const std::string base = os::baseName(path);
        check(ok && c.fftSize == 4096 && w.size() == 1 && w[0].rfind(base + ":2:", 0) == 0,
              "a file: read, messages named after the file");
        os::removeFile(path);

        bool req = false;
        os::unsetEnv("WVT_CONFIG");
        const ConfigDir folder{"/cfg", "next to the program"};
        check(configPath("/opt/a.conf", folder, req) == "/opt/a.conf" && req, "--config first, required");
        os::setEnv("WVT_CONFIG", "/etc/b.conf");
        check(configPath("", folder, req) == "/etc/b.conf" && req, "then $WVT_CONFIG, required");
        os::unsetEnv("WVT_CONFIG");
        check(configPath("", folder, req) == "/cfg/wvt.conf" && !req, "then wvt.conf in the config folder, optional");
        check(configPath("", ConfigDir{}, req).empty() && !req, "no config folder: no file");
        os::setEnv("HOME", "/home/u");
        check(configPath("~/c.conf", folder, req) == "/home/u/c.conf", "~ in --config");
    }

    printf("config folder\n");
    {
        // A temporary tree:
        //   T/home/.config/wvt/{wvt.conf,zmq_a.ini}   the home folder
        //   T/portable/{wvt,config/}                  a program with config/ next to it
        //   T/repo/{build/wvt,config/}                the repository layout
        //   T/bare/                                   a program without a config/
        std::string t = os::tempDir() + "/wvt_config_dir_" + std::to_string(os::processId());
        for (const char* d : {"", "/home", "/home/.config", "/home/.config/wvt", "/portable", "/portable/config", "/repo",
                              "/repo/build", "/repo/config", "/bare"})
            os::makeDir(t + d);
        t = canonicalPath(t);
        for (const char* f : {"/home/.config/wvt/wvt.conf", "/home/.config/wvt/zmq_a.ini"})
            if (FILE* fp = os::openFile(t + f, "w")) fclose(fp);
        setHome(t + "/home");
        ConfigDir d;
        std::string err;

        check(!configFindDir(t + "/missing", t + "/portable", d, err) && !err.empty(), "--config-dir that does not exist: error");
        err.clear();
        check(configFindDir(t + "/bare", t + "/portable", d, err) && d.path == t + "/bare" && d.why == "--config-dir",
              "--config-dir first");
        check(configFindDir("", t + "/portable", d, err) && d.path == t + "/portable/config" && d.why == "next to the program",
              "then config/ next to the program");
        check(configFindDir("", t + "/repo/build", d, err) && d.path == canonicalPath(t + "/repo/config") && d.why == "above the program",
              "then config/ above the program (the repository from build/)");
        const std::string repoNote = configUnusedNote(d);
        check(repoNote.find("wvt.conf") != std::string::npos && repoNote.find("zmq_a.ini") != std::string::npos,
              "a note when ~/.config/wvt has files that are not used: " + repoNote);
        check(configFindDir("", t + "/bare", d, err) && d.path == t + "/home/.config/wvt" && d.why == "home folder",
              "then ~/.config/wvt");
        check(configUnusedNote(d).empty(), "no note when ~/.config/wvt is the folder");
        check(configFindDir("", "", d, err) && d.why == "home folder", "no program folder: ~/.config/wvt");
        setHome(t + "/bare");
        check(configFindDir("", t + "/bare", d, err) && d.path.empty(), "no folder at all: empty");
        check(configUnusedNote(ConfigDir{t + "/repo/config", "above the program"}).empty(),
              "no note when ~/.config/wvt does not exist");

        for (const char* f : {"/home/.config/wvt/wvt.conf", "/home/.config/wvt/zmq_a.ini"}) os::removeFile(t + f);
        for (const char* r : {"/home/.config/wvt", "/home/.config", "/home", "/portable/config", "/portable", "/repo/build",
                              "/repo/config", "/repo", "/bare", ""})
            os::removeDir(t + r);
    }

    printf("matching devices\n");
    {
        const DeviceInfo b205{"uhd", "serial=31DDAD7", "USRP B205mini (serial 31DDAD7)", "B205mini", "31DDAD7"};
        const DeviceInfo x310{"uhd", "addr=192.168.40.2", "USRP X310", "X310", "31F4A2C"};
        const DeviceInfo x310b{"uhd", "addr=192.168.40.3", "USRP X310", "X310", "31F4A2D"};
        const DeviceInfo x4{"skiq", "8N2Y", "Sidekiq X4 serial 8N2Y", "X4", "8N2Y"};
        const DeviceInfo x40{"skiq", "9A1B", "Sidekiq X40", "X40", "9A1B"};
        const DeviceInfo m2{"skiq", "#1", "Sidekiq M.2-2280", "M.2-2280", ""};
        const DeviceInfo bb{"bb", "12345", "Signal Hound BB60C", "BB60C", "12345"};
        const DeviceInfo noUhd{"uhd", "", "USRP (none detected)", "", ""};
        const DeviceInfo sim{"sim", "", "Simulator", "sim", ""};
        check(configTypeFits("b205", b205) && configTypeFits("usrp", b205) && !configTypeFits("b210", b205) &&
                  !configTypeFits("x4", b205),
              "b205 and usrp fit a B205mini; b210 and x4 do not");
        check(configTypeFits("x4", x4) && !configTypeFits("x4", x40) && configTypeFits("sidekiq", x40) &&
                  configTypeFits("m2-2280", m2) && !configTypeFits("m2", m2),
              "Sidekiq parts: equal names only (x4 is not X40, m2 is not M.2-2280)");
        check(configTypeFits("bb60", bb) && configTypeFits("sim", sim) && !configTypeFits("usrp", noUhd) &&
                  !configTypeFits("b205", noUhd),
              "bb60, sim; an entry without a device fits nothing");

        const Parsed p = parse(kExample);
        const SdrProfile* pb = configProfileFor(p.cfg, b205);
        const SdrProfile* px = configProfileFor(p.cfg, x310);
        check(pb && pb->index == 0 && px && px->index == 1, "the example: the B205mini gets sdr.0, the X310 sdr.1");
        check(!configProfileFor(p.cfg, x310b), "another X310 (other serial and address): no profile");
        const SdrProfile* pk = configProfileFor(p.cfg, x4);
        check(pk && pk->index == 3, "the X4 with serial 8N2Y gets sdr.3");
        const DeviceInfo card0{"skiq", "#0", "Sidekiq card 0", "X4", ""};
        const Parsed byCard = parse("sdr.0.type = x4\nsdr.0.args = \"#0\"   # quoted: not a comment\n");
        check(byCard.warnings.empty() && configProfileFor(byCard.cfg, card0) && !configProfileFor(byCard.cfg, x4),
              "args \"#0\": a card listed by its number");
        const Parsed bySerial = parse("sdr.4.type = usrp\nsdr.4.serial = 31ddad7\n");
        check(configProfileFor(bySerial.cfg, b205) && !configProfileFor(bySerial.cfg, x310), "serial: any case");

        const std::vector<DeviceInfo> list = {noUhd, x310, b205, bb, sim};
        check(configDefaultDevice(p.cfg, list) == 2, "sdr.default = b205: the B205mini, not the first device");
        check(configDefaultDevice(parse("sdr.default = bb60\n").cfg, list) == 3, "sdr.default = bb60");
        check(configDefaultDevice(parse(std::string(kExample) + "sdr.default = 1\n").cfg, list) == 1,
              "sdr.default = 1: the device that profile 1 matches");
        check(configDefaultDevice(parse("sdr.default = x4\n").cfg, list) == -1 && configDefaultDevice(WvtConfig{}, list) == -1,
              "no such device, or no sdr.default: -1");

        check(configSameDevice(b205, "uhd", "") && configSameDevice(b205, "uhd", "serial=31DDAD7") &&
                  configSameDevice(b205, "uhd", "31ddad7") && configSameDevice(x310, "uhd", "addr=192.168.40.2") &&
                  !configSameDevice(x310, "uhd", "addr=192.168.40.9") && !configSameDevice(noUhd, "uhd", "") &&
                  !configSameDevice(bb, "uhd", ""),
              "--device: the first device, by args, by serial");

        StreamConfig c;
        c.driver = "uhd";
        configApplyProfile(*pb, c);
        check(c.fc == 100e6 && c.rate == 61.44e6 && c.gain == 0 && !c.agc && c.antenna == "TX/RX" && c.bandwidth == 0 &&
                  c.ref == "internal",
              "apply sdr.0 to a USRP");
        StreamConfig k;
        k.driver = "uhd";
        configApplyProfile(*pb, k, {"rate", "gain", "agc", "port"});
        check(k.rate == 2.4e6 && k.gain == 30 && k.antenna.empty() && k.fc == 100e6, "options win: rate, gain, port kept");
        const Parsed bbP = parse("sdr.0.type = bb60\nsdr.0.ref_level_dbm = -30\nsdr.0.agc = on\nsdr.0.atten = 20\n");
        StreamConfig cb;
        cb.driver = "bb";
        configApplyProfile(bbP.cfg.sdrs[0], cb);
        check(cb.gain == -30 && !cb.agc && cb.bbAtten == 2 && warned(bbP, {"sdr.0.agc does not apply"}),
              "BB60: the reference level is the gain; agc does not apply and is not used");
    }

    printf("--write-config and --show-config\n");
    {
        const std::string def = configFileText(WvtConfig{});
        const Parsed d = parse(def);
        check(d.warnings.empty() && configFileText(d.cfg) == def, "the defaults: written, read back, the same text" + list(d));
        check(def.find("\nfft.size            = 1024") != std::string::npos &&
                  def.find("# display.db_min    = auto") != std::string::npos &&
                  def.find("# sdr.0.type        = b205") != std::string::npos &&
                  def.find("recording.max_seconds = 0") != std::string::npos,
              "keys with values, unset keys and the profile example as comments");
        const Parsed ex = parse(kExample);
        const std::string t = configFileText(ex.cfg);
        const Parsed back = parse(t);
        check(back.warnings.empty() && configFileText(back.cfg) == t && back.cfg.sdrs.size() == 5 &&
                  back.cfg.sdrs[0].rate == 61.44e6 && back.cfg.sdrs[1].args == "addr=192.168.40.2" && back.cfg.sdrDefault == "b205",
              "the example: written, read back, the same" + list(back));
        check(t.find("sdr.0.rate          = 61.44e6") != std::string::npos && t.find("sdr.1.fc            = 2.45e9") != std::string::npos,
              "numbers in scientific notation: 61.44e6, 2.45e9");
        const Parsed q = parse("sdr.0.type = x4\nsdr.0.args = \"#0\"\nrecording.name = \" a\\\"b\"\n");
        const Parsed q2 = parse(configFileText(q.cfg));
        check(q2.warnings.empty() && q2.cfg.sdrs[0].args == "#0" && q2.cfg.recordingName == " a\"b",
              "values with #, a quote or a leading space are written in quotes" + list(q2));
        const std::string show = configShowText(ex.cfg, {{"gpu", "$WVT_GPU"}});
        check(show.find("fft.size") != std::string::npos && show.find("t.conf:14") != std::string::npos &&
                  show.find("$WVT_GPU") != std::string::npos && show.find("(auto)") != std::string::npos &&
                  show.find("sdr.3.serial") != std::string::npos,
              "--show-config: values, file lines, sources, unset meanings, profiles");
    }

    printf("options\n");
    {
        std::string a0 = "wvt", a1 = "--config", a2 = "/x.conf", a3 = "file.iq", a4 = "--no-config", a5 = "--config=/y.conf",
                    a6 = "--config-dir", a7 = "/d1", a8 = "--config-dir=/d2";
        std::vector<char*> args = {a0.data(), a1.data(), a2.data(), a3.data(), a4.data(),
                                   a5.data(), a6.data(), a7.data(), a8.data()};
        std::string path, dir, err;
        bool none = false;
        check(configTakeArgs(args, path, dir, none, err) && args.size() == 2 && std::string(args[1]) == "file.iq" &&
                  path == "/y.conf" && dir == "/d2" && none,
              "--config FILE, --config=FILE, --config-dir DIR, --config-dir=DIR and --no-config come out of argv");
        std::vector<char*> bad = {a0.data(), a1.data()};
        check(!configTakeArgs(bad, path, dir, none, err) && !err.empty(), "--config without a file");
        std::vector<char*> badDir = {a0.data(), a6.data()};
        err.clear();
        check(!configTakeArgs(badDir, path, dir, none, err) && err.find("--config-dir") != std::string::npos,
              "--config-dir without a folder");
        check(configJoin("~/rec/", "wvt") == "~/rec/wvt" && configJoin("/data", "siggen") == "/data/siggen",
              "configJoin with and without a trailing /");
    }

    if (failures) {
        printf("%d check(s) failed\n", failures);
        return 1;
    }
    printf("all passed\n");
    return 0;
}
