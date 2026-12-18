#pragma once
// The run-time configuration file (issue #88, docs/design/config-file-plan.md):
// one "key = value" per line, "#" comments. A table of keys drives the parse;
// each key has a type, a help line and the WvtConfig field it sets. The file
// changes the built-in defaults below; the environment, the options and the
// GUI change them after it.
#include <cmath>
#include <map>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "device/sdr_device.h"
#include "dsp/dsp.h"
#include "io/file_container.h"
#include "io/iq_file.h"

// The settings of one SDR (sdr.N.* in the file). Fields that are not set keep
// the device's default.
struct SdrProfile {
    int index = -1;    // N in sdr.N.*
    int line = 0;      // the first line of the profile, for messages
    std::string type;  // "b205", "x310", "bb60", "x4", "rtlsdr", ... (configSdrTypes)
    std::string serial, args;
    std::optional<double> fc, rate, gainDb, refLevelDbm;
    std::optional<double> bandwidth;  // 0 = automatic
    std::optional<bool> agc, extRef, biasTee;
    std::optional<std::string> port, ref;
    std::optional<int> channel, ppm;
    std::optional<int> atten;           // BB60: -1 automatic, 0-3 = 0, 10, 20, 30 dB
    std::optional<int> amp;             // BB60: -1 automatic, 0-3
    std::optional<int> directSampling;  // RTL-SDR: 0 off, 1 I branch, 2 Q branch
};

struct WvtConfig {
    // Folders: "~" is the home folder. File names start with the *Name values.
    std::string recordingFolder = "~/wvt-recordings/", recordingName = "wvt";
    std::string snapshotFolder = "~/wvt-recordings/";
    std::string siggenFolder = "~/wvt-recordings/", siggenName = "siggen";
    std::string audioFolder = "~/wvt-recordings/";

    // File formats
    FileContainer recordingContainer = FileContainer::SigMF;
    bool recordingCf32 = false;  // false: the device's native samples
    double recordingMaxSeconds = 0;  // 0 = no limit
    FileContainer siggenContainer = FileContainer::SigMF;
    SampleFormat siggenSample = SampleFormat::CF32;
    BlueOptions blue;  // BLUE files (format blue): type 1000, or 2000 with frames
    bool exportBandCi16 = false;  // region export with a band filter: ci16, else cf32

    // File waterfall
    int fftSize = 1024;
    WindowType fftWindow = WindowType::BlackmanHarris;
    double fftOverlapPct = 50;
    std::string colormap = "viridis";
    double dbMin = NAN, dbMax = NAN;  // NaN = automatic

    // Live spectrum (LiveParams)
    int liveFftSize = 2048;
    WindowType liveWindow = WindowType::BlackmanHarris;
    int liveAvg = 0;  // 0 = automatic
    double liveRowsPerSec = 30;
    int liveMaxColumns = 2048;
    int liveHistoryRows = 600;
    bool liveDensity = false;
    double liveDensityDecay = 2;  // s; 0 = none

    // General
    std::string gpu = "auto";  // auto | on | off
    int gpuDevice = -1;        // -1 = the best GPU
    double uiScale = 1;
    int uiWidth = 1600, uiHeight = 950;
    std::string logFolder;  // empty: $WVT_LOG_DIR, then the temp folder ($TMPDIR or /tmp; Windows %TEMP%)

    // Network stream (issue #96, #157): the default address of the built-in
    // format. TCP: the publisher's host:port, where subscribers connect (the
    // publisher listens on *: its port, defaultPublishAddress). UDP
    // (udp://..., a multicast group): where the subscriber receives. Empty =
    // this computer's address (defaultStreamAddress).
    std::string zmqAddress;
    int zmqTtl = 1;  // multicast hops
    // The message format of the ZMQ stream device (issue #101): "wvt" or
    // empty = the built-in format, else the id of <config folder>/zmq_<id>.ini.
    std::string zmqFormat;
    // The message format of the publisher (issue #101), as zmqFormat.
    std::string publishFormat;

    // Transmit limits; they only make the other limits stricter
    double txMaxGainDb = NAN;                         // NaN = no limit from the file
    std::vector<std::pair<double, double>> txAllow;  // bands in Hz; empty = no limit from the file
    bool txNone = false;  // --show-config only: the bands of the sources do not overlap (never read from a file)

    // SDRs
    std::string sdrDefault;  // a type (configSdrTypes) or a profile index; empty = the first device found
    std::vector<SdrProfile> sdrs;  // sorted by index

    // Where each key that the file set came from: key -> "wvt.conf:12".
    std::map<std::string, std::string> origin;
};

// The SDR types of sdr.N.type, and the driver of each ("uhd", "bb", "skiq",
// "rtlsdr", "sim").
const std::vector<std::pair<const char*, const char*>>& configSdrTypes();
// The driver of a type, or nullptr for an unknown type. Any case.
const char* configSdrDriver(const std::string& type);

// True when `type` names this device: the same driver, and the model fits.
// "b205" fits "B205mini" (USRP models by prefix); a Sidekiq part must be
// equal ("x4" is not "X40"); "usrp", "bb60", "sidekiq", "rtlsdr" and "sim" fit
// every device of their driver. An entry without a device ("none detected")
// fits nothing.
bool configTypeFits(const std::string& type, const DeviceInfo& d);

// The profile for a device: the first profile whose type fits it and whose
// serial and args, where set, match it (args: each "k=v" of the profile is in
// the device's args). nullptr when none does.
const SdrProfile* configProfileFor(const WvtConfig& cfg, const DeviceInfo& d);

// True when the listed device is the one that --device DRIVER:ARGS names:
// the same driver, and ARGS empty (the first device), equal to its args, a
// part of them, or its serial.
bool configSameDevice(const DeviceInfo& listed, const std::string& driver, const std::string& args);

// The device that sdr.default asks for: the index in `devices` of the first
// one that profile N matches (sdr.default = N) or that the type fits
// (sdr.default = b205). -1 when sdr.default is empty or nothing fits.
int configDefaultDevice(const WvtConfig& cfg, const std::vector<DeviceInfo>& devices);
// The ZMQ stream entry of a device list receives on zmq.address, when it is set.
void configApplyZmqAddress(const WvtConfig& cfg, std::vector<DeviceInfo>& devices);

// Copies the fields that the profile sets into c, except those named in
// `keep` (fields set on the command line: "fc", "rate", "gain", "agc", "port",
// "bandwidth", "ref", "channel", "atten", "amp", "ext_ref", "bias_tee", "ppm",
// "direct_sampling"). For a BB60 the gain is the reference level.
void configApplyProfile(const SdrProfile& p, StreamConfig& c, const std::vector<std::string>& keep = {});

// Parses the text of a configuration file into cfg. Keys that the text does
// not set keep their values. `name` goes in the messages ("wvt.conf:12: ...").
// Problems go to warnings, one line each; the rest of the text still applies.
void parseConfig(const std::string& text, const std::string& name, WvtConfig& cfg, std::vector<std::string>& warnings);

// Reads and parses a file. False (err set) when it cannot be read.
bool loadConfigFile(const std::string& path, WvtConfig& cfg, std::vector<std::string>& warnings, std::string& err);

// The config folder (issue #101): it holds wvt.conf and the other user
// configuration files (zmq_*.ini). wvt uses the first of these that exists,
// and only that one:
//   1. --config-dir DIR
//   2. <program folder>/config
//   3. <program folder>/../config   (the repository's config/ from build/)
//   4. ~/.config/wvt (Windows: %APPDATA%\wvt)
struct ConfigDir {
    std::string path;  // empty: no folder exists
    std::string why;   // "--config-dir", "next to the program", "above the program", "home folder"
};
// The home folder entry: ~/.config/wvt (Windows: %APPDATA%\wvt).
std::string configHomeDir();
// Finds the folder. `exeDir` is the program folder (executableDir(); a
// parameter for the checks). False (err set) only when --config-dir names a
// folder that does not exist.
bool configFindDir(const std::string& option, const std::string& exeDir, ConfigDir& out, std::string& err);
// When wvt uses a folder other than ~/.config/wvt and that folder has wvt.conf
// or zmq_*.ini files, a line that says they are not used; else empty.
std::string configUnusedNote(const ConfigDir& dir);

// The file to read: `option` (--config) if given, else $WVT_CONFIG, else
// <dir>/wvt.conf, else empty (no folder). `required` is true when the user
// named the file (option or $WVT_CONFIG): then a missing file is an error,
// else it is skipped.
std::string configPath(const std::string& option, const ConfigDir& dir, bool& required);

// Takes --config FILE, --config=FILE, --config-dir DIR, --config-dir=DIR and
// --no-config out of args (args[0] is the program name), as logParseArgs does
// for the log options, so that the file is read before the log starts. False
// (err set) when --config or --config-dir has no value.
bool configTakeArgs(std::vector<char*>& args, std::string& path, std::string& dir, bool& noConfig, std::string& err);

// A folder and a file name start: "~/rec" + "wvt" -> "~/rec/wvt".
std::string configJoin(const std::string& folder, const std::string& name);

// A number in base units, plain or in scientific notation ("61.44e6", "-20").
// No SI suffixes: "61.44M" fails, and hint gets "use 61.44e6".
bool parseConfigNumber(const std::string& s, double& out, std::string& hint);

// The text of a configuration file for cfg (--write-config): every key with
// its value and a comment, in sections. A key that is not set is a comment
// line with an example. Parsing the text gives cfg again.
std::string configFileText(const WvtConfig& cfg);

// One line per key (--show-config): the name, the value in effect and where
// it came from: sources[key] if there ("$WVT_GPU", "--scale"), else the file
// line (cfg.origin), else "default".
std::string configShowText(const WvtConfig& cfg, const std::map<std::string, std::string>& sources);

// All key names, for help and "did you mean" (sdr.N.* as "sdr.N.<field>").
std::vector<std::string> configKeyNames();
