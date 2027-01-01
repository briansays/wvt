#pragma once
#include <future>
#include <memory>
#include <string>
#include <vector>

#include "app/config.h"
#include "audio/audio_engine.h"
#include "dsp/analysis.h"
#include "dsp/engine.h"
#include "dsp/extract.h"
#include "dsp/identify_scan.h"
#include "dsp/measure.h"
#include "dsp/suppress.h"
#include "imgui.h"
#include "implot.h"
#include "device/live.h"
#include "device/live_signals.h"
#include "net/zmq_format.h"
#include "siggen/siggen_out.h"
#include "io/session.h"
#include "io/snapshot.h"
#include "common/ui_util.h"

class PlatformWindow;

struct CliOverrides {
    bool haveFmt = false;
    SampleFormat fmt = SampleFormat::CF32;
    bool bigEndian = false;
    bool haveRate = false;
    double rate = 0;
    bool haveFc = false;
    double fc = 0;
    int64_t header = -1;
    bool swapIQ = false;
};

class App {
public:
    // cfg: the defaults from the configuration file (issue #88).
    App(PlatformWindow& win, const WvtConfig& cfg);
    ~App();
    // A recording, or a session file (issue #76), which opens its recording
    // and puts back the state it saved.
    bool openFile(const std::string& path, const CliOverrides& o = {});
    // Writes the file viewer's state as a session (File > Save file session, --session-out).
    bool saveSession(const std::string& path, bool overwrite, std::string& err) const;
    void frame();
    bool busy() const;
    // File > Quit or Ctrl+Q
    bool quitRequested() const { return quit_; }
    void setView(double t0, double t1);
    // Loads only [t0, t1) seconds of the file; -1 = file start / end. Kept for
    // the next file. Returns false (and keeps the old segment) on a bad value.
    bool setSegment(double t0, double t1);
    void setChannel(double offset, double bw);

    // Live device mode (app_live.cpp)
    bool startDevice(const StreamConfig& cfg);
    bool startRecording(const RecordConfig& cfg);
    // Marks the signals on the live waterfall (issue #121), with the settings
    // of s. inChannel: only in the channel. rec: also record when one starts.
    void detectLive(const LiveSignals& s, bool inChannel, const RecordConfig* rec);
    // Publishes the live stream over ZMQ on UDP (issue #96); needs a running device.
    bool startPublishing(const PublishConfig& cfg);
    bool isLive() const { return liveMode_; }
    int liveRowsReceived() const { return liveFilled_; }

    // Signal generator window (app_siggen.cpp)
    void openSigGen(const WaveformParams* p = nullptr);
    void setTxLimits(const TxLimits& l) { txCfg_.limits = l; }  // issue #49
    bool sigGenPreviewReady() const { return sgPrev_ != nullptr; }

    // Audio window (app_audio.cpp)
    void openAudio(const AudioParams* p = nullptr, bool play = false);
    void setAudioOutput(const std::string& device, double volumeDb);
    // Playing or exporting: the main loop keeps running (the playhead moves).
    bool audioBusy() const;
    // A region export is running (issue #18).
    bool exportBusy() const;
    // Opens the export window with the channel's band when the channel
    // filter is on, else with the view.
    void openExport() { exportFrom(demod_.chanEnable ? 1 : 0); }
    // Plot snapshots (issue #13): call after the frame is rendered. Writes the
    // PNG files when an export is due on this frame.
    void afterRender();
    // Opens the snapshot window (File > Save plot snapshots..., the status bar button).
    void openSnapshot() { snapOpen_ = true; }
    // The Analysis window (issue #111), on tab `kind` (an AnaKind; -1 = as it was).
    void openAnalysis(int kind = -1);
    // --analyze-opt for the window's settings (anaSetOptions).
    bool setAnalysisOptions(const std::string& list, std::string& err);
    bool analysisBusy() const;
    // The Suppression window (issue #161).
    void openSuppression() { supOpen_ = true; }
    // Opens it with these settings (--suppress).
    void openSuppression(const DetectParams& d, const SuppressRules& r, const SuppressParams& p) {
        supDetect_ = d;
        supRules_ = r;
        supParams_ = p;
        supOpen_ = true;
    }
    bool suppressionBusy() const;
    // Labels each signal in the view with a best guess of what it is (--identify).
    void identifyView();
    bool identifyBusy() const;

private:
    // UI sections
    void drawMenuBar();      // app_menu.cpp
    void drawHelpWindows();  // keyboard help and About (app_menu.cpp)

    // file sessions (app_session.cpp, issue #76)
    bool openFileOnly(const std::string& path, const CliOverrides& o);  // a recording, not a session
    bool openSession(const std::string& path);
    Session sessionFromState() const;
    void openSaveSession();
    void drawSessionWindow();
    // A file dialog for a recording or a session, then openFile() (file_dialog.h).
    // Without a dialog it puts the cursor in the File box instead.
    void browseOpenFile();
    void reportBrowseError(const std::string& err);
    void chainNoteError(const std::string& msg);  // the chain window's note line (app_chain.cpp)
    // A button that replaces the folder of a path prefix (the recording
    // prefixes) from a folder dialog, keeping the file name part.
    void browsePrefixFolder(const char* label, char* prefix, size_t size);
    void drawToolbar();
    void drawOverview(float h);
    void drawLeft();
    // No file and not live: what to do first, in place of empty plots.
    void drawEmptyState(float height);
    void drawRight();
    void drawStatusBar();
    void handleShortcuts();
    // GPU (issue #3): only in a GPU build
    std::string gpuTag(bool live) const;
    void drawStatusRight(const std::string& lead, const std::string& rest, bool live);
    float statusLeftW(const std::string& lead, const std::string& rest, bool live) const;

    // plot helpers
    bool beginTimePlot(const char* id, const char* ylabel, float h, bool autoY, ImPlotFormatter yfmt = nullptr,
                       void* yud = nullptr, bool legend = false);
    void endTimePlot(SnapPlot p);
    void plotHeader(const char* name, bool* show, const ImVec4& col, const char* readout);
    void drawChannelOverlay(bool vertical);
    void drawAnnotations();  // the SigMF annotations of the file on the waterfall (issue #121)
    void drawFreqMarkers();
    void drawTimeMarkersVertical();
    void drawTimeMarkersHorizontal();
    void logViewSpectrum();  // issue #29

    // flow layout helpers (label + field, wrapping to the next line when needed)
    void flowBegin() { flowFirst_ = true; }
    void flow(float w);
    void label(const char* text, float fieldW);

    // state changes
    std::string onSourceChanged(bool resetView);  // returns a segment note, or ""
    std::string applySegment();
    void resetTimeView();
    double tBegin() const { return fs_ > 0 ? segS0_ / fs_ : 0; }
    double tEnd() const { return fs_ > 0 ? segS1_ / fs_ : 0; }
    bool segmentActive() const { return file_ && (segS0_ > 0 || segS1_ < nSamples_); }
    void setFs(double fs);
    void setFc(double fc);
    void pan(double frac);
    void showAll();       // the whole file (or segment) and the full band; live: the full band
    void toggleExport();
    void addBookmark();  // opens (with the view) or closes the export window
    void zoom(double factor);
    void submitRequests();
    void pollResults();
    void recolor();
    void buildLut();
    double valueAt(const Series& s, double t) const;
    float wfValueAt(double t, double f) const;
    bool workersBusy() const;
    std::string computingText() const;  // the status bar lead while workers run

    // live mode (app_live.cpp)
    void drawSourceSelector(float width);
    void drawDeviceToolbar();
    void drawZmqFormat(bool running);  // the Format combo of the ZMQ stream device (issue #101)
    void scanZmqFormats();
    bool zmqFormatCombo(const char* id, std::string& cur, bool publish, bool& wasOpen);
    bool publishLoops(const std::string& address);
    void drawRecordBar();
    void drawPublishBar();
    void drawLiveLeft();
    void drawLiveStatusBar();
    void handleLiveShortcuts();
    void enterLive();
    void leaveLive();
    void scanDevices();
    void pollScan();
    void selectDevice(const DeviceInfo& d);
    bool restartDevice();
    void pollLive();
    void resetLiveHistory(uint64_t gen, int cols);
    void recolorLiveRow(int row);
    void recolorLiveAll();
    float liveValueAt(double ago, double f) const;
    bool liveRecording() const;

    // signal generator (app_siggen.cpp)
    void drawSigGenWindow();
    void drawSigGenWaveform();
    void drawSigGenPreview();
    void drawSweepPreview(const SigPreviewRes& r);
    void drawSweepRows(WaveformParams& p);
    void drawSigGenFile();
    void drawSigGenLoopback();
    void drawSigGenTx();
    void drawSigGenPlayback();
    void setPlaybackFile(const std::string& path, bool fromViewer = false);
    // chain playback (app_chain.cpp)
    void drawSigGenChain();
    void drawChainItem(ChainItem& c, const SigPreviewRes::ChainInfo* info);
    void drawChainPreview(const SigPreviewRes& r);
    void addChainItem(const std::string& path, bool fromViewer = false, bool markers = false);
    bool chainLoaded(int* loaded = nullptr) const;  // every item is in the playback cache
    void pollSigGen();
    bool sigGenBusy() const;
    bool sigGenLoopback() const;
    bool startLoopback();
    bool startTx();
    void stopTx(const std::string& why);

    // region export (app_export.cpp, issue #18)
    void drawExportWindow();
    void drawExportRegion(bool waterfall);  // the region on the waterfall, or the time range on a time plot
    void waterfallExportInput(bool& openMenu);  // crosshair selection on the waterfall
    void drawWaterfallMenu();
    void exportFrom(int what);  // ExportFill
    ExtractConfig exportConfig() const;
    void startExport(bool overwrite);
    void pollExport();

    // the Suppression window (app_suppress.cpp, issue #161)
    void drawSuppressWindow();
    void pollSuppression();
    void clearSuppression();  // a new file or format
    void drawSuppressHighlights();  // the matched signals on the waterfall
    // The scan request for the window's scope; false (and why) when there is none.
    bool suppressScanReq(SuppressScanReq& q, std::string& why) const;
    // The matches of the scan shown, and the preview, again when the rules change.
    void updateSuppressMatches();
    // One before / after picture with the boxes; after: the suppressed one.
    void drawSuppressPicture(const char* id, bool after, float w, float h);
    JsonValue suppressionToJson() const;
    void suppressionFromJson(const JsonValue& v);

    // identification of the signals in the view (app_identify.cpp)
    void drawIdentifyControls();
    void drawIdentify();  // the labels on the waterfall
    void drawIdentifyTooltip(const IdentScanSignal& s);
    void drawIdentifyMenu();
    void pollIdentify();
    void clearIdentify();  // also for a new file or format

    // point measurements (app_measure.cpp, issue #80)
    void pointInput(MeasPlot frame);  // M or Alt+click on the hovered plot puts a marker there
    void drawPoints(MeasPlot frame);  // the markers on this plot (I = the I/Q plot), lines for the others
    void placePoint(MeasPlot frame, double x, double y);
    void clearPoints();
    // Shift+P: a point marker on the strongest peak of the spectrum in view
    // that has no marker yet (a keyboard path to P1 and P2). Runs inside the
    // spectrum plot, which sets keyPeakPoint_.
    void placePeakPoint();
    bool pointSeries(MeasPlot p, const std::vector<double>*& xs, const std::vector<double>*& ys) const;
    double pointValue(int k) const;  // NaN when not known
    std::string pointValueText(MeasPlot p, double v) const;
    std::string pointText(int k) const;
    std::string pointDeltas(bool full) const;  // P2 minus P1
    std::string pointReadout() const;          // for the status bar

    // the Analysis window (app_analysis.cpp, issue #111)
    void drawAnalysisWindow();
    void pollAnalysis();
    void clearAnalysis();  // a new file or format: the results are for the old one
    // The window's state in a file session (issue #111), and back.
    JsonValue analysisToJson() const;
    void analysisFromJson(const JsonValue& v);
    bool analysisRegion(AnaRegion& g, std::string& why) const;
    bool analysisTemplate(double& t0, double& t1, std::string& why) const;
    // A density or dB image as texture `slot`, made again when key (the result) changes.
    void analysisTexture(int slot, const void* key, const std::vector<float>& v, int w, int h, bool logScale, float lo,
                         float hi);
    void drawAnMeasure(const AnaRes* r);
    void drawAnSpectrum(const AnaRes* r);
    void drawAnHistogram(const AnaRes* r);
    void drawAnConstellation(const AnaRes* r);
    void drawAnPulses(const AnaRes* r);
    void drawAnCorrelation(const AnaRes* r);
    void drawAnSymbols(const AnaRes* r);
    void drawAnCyclo(const AnaRes* r);
    void drawAnDemod(const AnaRes* r);
    void drawAnDetect(const AnaRes* r);
    void drawAnPhaseNoise(const AnaRes* r);
    void drawAnRangeDoppler(const AnaRes* r);
    void drawAnIdentify(const AnaRes* r);
    // Writes the signals of r into the recording's .sigmf-meta as annotations (issue #121).
    void saveDetectAnnotations(const AnaRes& r);
    void setAnnotations(std::vector<SigmfAnnotation> a);
    // The Symbols tab's cursors on a time plot of the viewer: drag S0 to move
    // the timing, and the second handle to change the rate.
    void drawSymbolCursors();
    bool symbolCursorsReady() const;

    // ImGui::Begin() for a tool pane: a native window of its own when the
    // platform has them (issue #190), else a window inside the main window.
    bool beginPane(const char* name, bool* open, ImGuiWindowFlags flags = 0);

    // plot snapshots (app_snapshot.cpp, issue #13)
    void drawSnapshotWindow();
    void snapNote(SnapPlot p, ImVec2 a, ImVec2 b);  // where plot p is drawn on this frame
    void snapNotePlot(SnapPlot p, float top = -1);  // the current ImPlot frame (from top, if given)
    void plotFrame(ImVec2& a, ImVec2& b) const;     // the corners of the current ImPlot frame
    void snapNoteItem(SnapPlot p);                  // add the last item (the colour bar)
    void snapClipToWindow();  // plots noted from now on are clipped to the current window
    void snapClipReset();     // ... or not clipped (the default)
    bool snapVisible(SnapPlot p) const;
    std::string statusText() const;  // the status line, or a recent snapshot note
    void saveSnapshots();

    // audio (app_audio.cpp)
    void drawAudioWindow();
    void drawAudioOverlay();
    void drawPlayhead(bool vertical);
    void playFrom(double t);
    void pollAudio();
    bool playAudio(int64_t from = -1);
    void stopAudio(const std::string& why = {});
    void syncAudioChannel();
    void setAudioMode(int mode);
    void playRange(int64_t& s0, int64_t& s1) const;
    const char* rangeName(int r) const;  // audio range name ("Whole segment" when one is loaded)

    PlatformWindow& win_;
    std::unique_ptr<Worker<WaterfallReq, WaterfallRes>> wfWorker_;
    std::unique_ptr<Worker<DemodReq, DemodRes>> dmWorker_;
    std::unique_ptr<Worker<OverviewReq, OverviewRes>> ovWorker_;

    // source
    std::shared_ptr<IqFile> file_;
    char pathBuf_[2048] = {};
    FormatParams fp_;
    double fs_ = 1e6, fc_ = 0;
    int64_t nSamples_ = 0;
    double dur_ = 0;
    // Time segment (issue #16): as typed (-1 = file start / end), and the
    // samples [segS0_, segS1_) it selects. Views stay in file time.
    double segT0_ = -1, segT1_ = -1;
    int64_t segS0_ = 0, segS1_ = 0;
    std::string status_;
    std::string metaNote_;
    bool truncWarned_ = false;  // the file got shorter while open (issue #41)

    // linked view ranges (shared by all plots through ImPlot axis links)
    double tmin_ = 0, tmax_ = 1;
    double fmin_ = -0.5e6, fmax_ = 0.5e6;
    bool relFreq_ = false;
    AxisFmt tFmt_{"s", &tmin_, &tmax_};
    AxisFmt fFmt_{"Hz", &fmin_, &fmax_};

    // waterfall parameters
    int nfft_ = 1024;
    int window_ = (int)WindowType::BlackmanHarris;
    double overlapPct_ = 50;
    int maxRows_ = 1024;
    int maxCols_ = 2048;
    int avg_ = 1;
    float dbMin_ = -110, dbMax_ = -20;
    bool autoDb_ = true;
    int cmap_ = 0;
    bool showPeak_ = true;
    float leftFrac_ = 0.45f;
    float specFrac_ = 0.25f;
    bool fitSpecY_ = true;
    std::shared_ptr<WaterfallRes> specLogged_;  // the result logViewSpectrum last logged (held, so no address reuse)
    bool specLoggedEmpty_ = false;              // ... or that it logged "no result yet"
    int specWarnings_ = 0;

    // demodulation parameters (src/s0/s1 filled in per frame)
    DemodReq demod_;
    bool showIQ_ = true, showAM_ = true, showFM_ = true, showPM_ = true;
    bool autoY_[4] = {true, true, true, true};
    float plotH_ = 0;  // 0 = fit to window

    // plot snapshots: the plot rectangles of the current frame, the clip of their
    // window, and the frame number they are from (only that frame's are valid).
    struct SnapArea {
        ImVec2 a, b, clipA, clipB;
        ImGuiID viewport = 0;  // the native window that it is in
        int frame = -1;
    };
    SnapArea snapArea_[kSnapPlots];
    bool snapOpen_ = false;

    // File > Save file session
    bool sessOpen_ = false, sessOverwrite_ = false, sessMsgErr_ = false;
    char sessPath_[2048] = {};
    std::string sessMsg_;
    bool snapSel_[kSnapPlots] = {true, true, true, true, true, true, true, true};
    char snapDir_[1024] = "~/wvt-recordings/";
    int snapCountdown_ = 0;  // frames until the capture; 0 = none due
    ImVec2 snapMouse_;       // the pointer, put back after the capture
    std::string snapErr_;      // the folder could not be made
    float snapHeaderTop_ = 0;  // top of the current time plot's header
    ImVec2 snapClipA_, snapClipB_;  // the clip for snapNote
    std::string snapNoteMsg_;
    bool snapNoteErr_ = false;
    double snapNoteUntil_ = 0;

    // region export
    bool exOpen_ = false;
    double exT0_ = 0, exT1_ = 0, exLo_ = 0, exHi_ = 0;  // seconds, absolute Hz
    bool exFullBand_ = true, exCi16_ = false, exInSamples_ = false, exCenterBw_ = false;
    char exPath_[1024] = {};
    bool exPathAuto_ = true;  // the name follows the region until it is edited
    std::unique_ptr<ExtractJob> exJob_;
    ExtractJob::Status exSt_;
    ExtractConfig exPlanCfg_;  // the config exPlan_ was made for
    ExtractPlan exPlan_;
    double exPlanAt_ = 0;
    std::string exMsg_;
    bool exMsgErr_ = false;
    bool exSelecting_ = false, exDragging_ = false;
    double exDragT_ = 0, exDragF_ = 0;
    double fileStart_ = 0;  // SigMF start time of the open file (s since 1970), 0 = unknown

    // markers & hover
    bool tMarkers_ = false, fMarkers_ = false;
    double tm1_ = 0, tm2_ = 0, fm1_ = 0, fm2_ = 0;
    double hoverT_ = NAN, hoverF_ = NAN, nextHoverT_ = NAN, nextHoverF_ = NAN;

    // point markers (issue #80)
    bool pointsShown_ = false;
    PointMarker pts_[2];
    int nextPt_ = 0;         // the marker the next placement replaces
    bool keyPeakPoint_ = false;  // Shift+P was pressed: placePeakPoint in the next spectrum plot
    double ptSecPerPx_ = 0;  // of the time plots: how near a sample must be to read its value
    struct PtCache {         // a trace value, kept while the marker is out of the view
        double v = NAN;
        DemodReq req;
        PointMarker at;
    };
    mutable PtCache ptCache_[2];

    // overview scrubbing
    bool ovScrub_ = false;

    struct Bookmark {
        std::string name;
        double t0, t1;
    };
    std::vector<Bookmark> bookmarks_;
    int bookmarkSel_ = -1;
    // The SigMF annotations of the file (by sample_start), and View > Annotations.
    std::vector<SigmfAnnotation> annotations_;
    bool showAnnotations_ = true;
    int64_t annMaxCount_ = 0;  // the largest sample_count, to find the ones in the view

    // results
    std::shared_ptr<WaterfallRes> wf_;
    std::shared_ptr<DemodRes> dm_;
    std::shared_ptr<OverviewRes> ov_;
    ImTextureID wfTex_ = 0;
    bool needRecolor_ = false;
    std::vector<uint32_t> lut_;
    int lutCmap_ = -1;
    std::vector<uint32_t> rgba_;

    bool flowFirst_ = true;
    bool focusPath_ = false;  // File > Open: put the cursor in the path box
    bool quit_ = false;
    bool helpOpen_ = false, aboutOpen_ = false;
    ImTextureID avatarTex_ = 0;  // the About window's picture, made when it first opens
    bool avatarTried_ = false;
    bool showOverview_ = true;

    // --- live device mode ---
    bool liveMode_ = false;
    std::unique_ptr<LiveEngine> live_;
    LiveEngine::Stats liveStats_;
    StreamConfig devCfg_;
    std::vector<DeviceInfo> devices_;
    bool devicesScanned_ = false;
    std::future<std::vector<DeviceInfo>> scanJob_;  // a device scan in the background (a network scan takes ~0.5 s)
    bool devPicked_ = false;  // a device was chosen (command line or the list): a scan does not change it
    WvtConfig cfg_;           // the configuration file: SDR profiles and sdr.default (issue #88)
    bool devSelected_ = false;  // selectDevice ran: devCfg_ is a chosen device, not the built-in default
    DeviceCaps devCaps_;      // of the device last opened (antennas, channels, ranges)
    char devArgs_[256] = {};
    char antenna_[32] = {};
    // The ZMQ message formats (issue #101), scanned again each time the
    // Format combo opens, so a new file shows without a restart.
    std::vector<StreamFormatEntry> zmqFormats_;
    bool zmqFormatsScanned_ = false;
    bool zmqFormatOpen_ = false;
    bool pubFormatOpen_ = false;
    std::string liveErr_;
    double fileFs_ = 1e6, fileFc_ = 0;  // file-mode values while live mode borrows fs_/fc_
    double liveViewFc_ = NAN, liveViewFs_ = NAN;

    RecordConfig recCfg_;
    FileContainer exContainer_ = FileContainer::SigMF;  // region export
    BlueOptions exBlue_;
    char recPrefix_[1024] = {};
    std::string recErr_;
    bool recWasActive_ = false;  // for logging a recording that fails on its own
    std::string lastRecording_;  // path to reopen in file mode

    // Publishing over the network (issue #96)
    char pubAddr_[256] = {};  // the subscriber's address or a group; empty = this computer's address at first use
    int pubTtl_ = 1;
    std::string pubFormat_;  // the publisher's message format (issue #101): "" or "wvt" = the built-in format
    std::string pubErr_;
    bool pubWasActive_ = false;  // for the error of a publisher that stops on its own

    LiveParams liveParams_;
    DensityImage liveDens_;
    int liveHistory_ = 600;  // waterfall rows kept
    int specAvgRows_ = 8;    // spectrum average time constant in rows
    bool liveAutoDb_ = true;
    double liveAutoAt_ = 0;

    // waterfall history: a ring of liveRows_ x liveCols_, newest row at liveHead_-1
    uint64_t liveGen_ = 0;
    int liveCols_ = 0, liveRows_ = 0, liveFilled_ = 0, liveHead_ = 0;
    double liveF0_ = 0, liveF1_ = 0;
    std::vector<float> liveDb_;
    std::vector<uint32_t> liveRgba_;
    ImTextureID liveTex_ = 0;
    bool liveTexDirty_ = false;
    int liveLutCmap_ = -1;
    float liveDbMin_ = 0, liveDbMax_ = 0;  // range the texture was colored with
    // signals on the live waterfall (issue #121)
    LiveSignals liveSig_;
    bool liveDetect_ = false, liveDetectChan_ = false;  // on; only in the channel
    void pollLiveSignals(const LiveRows& r);
    void armLiveSignals(bool on);
    void drawLiveSignalControls();
    void drawLiveSignals(double dt);  // in the waterfall plot
    std::vector<double> liveSpecF_, liveAvgLin_, livePeakLin_, liveAvgDb_, livePeakDb_;
    bool liveFitY_ = true, liveFitSpecY_ = true;
    double liveHoverAgo_ = NAN, liveNextHoverAgo_ = NAN;

    // --- signal generator ---
    bool sgOpen_ = false;
    WaveformParams sg_;
    ParamCheck sgCheck_;
    bool sgReady_ = false;  // valid, and a playback recording is loaded
    char sgPlayPath_[1024] = {};
    std::string sgPlayNote_;
    bool sgPlayNoteWarn_ = false;  // the file's datatype is not supported (issue #44)
    char sgStagger_[256] = {};
    int sgOutput_ = 0;  // 0 file, 1 loopback, 2 transmit
    FileGenConfig sgFileCfg_;
    char sgPrefix_[1024] = {};
    bool sgByPulses_ = false;
    std::unique_ptr<FileGenJob> sgFile_;
    FileGenJob::Status sgFileSt_;
    std::string sgFileMsg_, sgLastFile_;
    bool sgFileFailed_ = false;
    std::unique_ptr<Worker<SigPreviewReq, SigPreviewRes>> sgPrevWorker_;
    std::shared_ptr<SigPreviewRes> sgPrev_;
    bool sgPrevTrain_ = false;
    char sgChainAdd_[1024] = {};
    char sgChainFile_[1024] = {};
    int sgChainSel_ = -1;  // item whose details show
    std::string sgChainNote_;
    bool sgChainNoteErr_ = false;
    std::unique_ptr<TxEngine> tx_;
    TxEngine::Stats txStats_;
    TxConfig txCfg_;
    char txArgs_[256] = {};
    char txAntenna_[32] = {};
    bool txArmed_ = false;
    std::string txErr_;

    // --- the Analysis window (issue #111) ---
    std::unique_ptr<Worker<AnaReq, AnaRes>> anWorker_;
    bool anOpen_ = false;
    int anTab_ = 0, anTabWant_ = -1;
    int anRegion_ = 0;  // 0 view, 1 time markers, 2 bookmark, 3 whole segment
    int anBookmark_ = 0;
    bool anUseChan_ = true;  // the viewer's channel filter, when it is on
    double anMaxSamples_ = 16e6;
    AnaReq anReq_;  // the settings of each tab (the kind and the region are set each frame)
    std::shared_ptr<AnaRes> anRes_[kAnaKinds];
    struct AnTex {
        ImTextureID id = 0;
        const void* key = nullptr;
        int cmap = -1;
        float lo = 0, hi = 0;
    };
    AnTex anTex_[9];  // constellation density, eye, spectral correlation, detection spectrogram, persistence spectrum, bit raster,
                      // range-Doppler map; the Suppression window's before and after pictures
    AnTex densTex_;   // the live persistence spectrum
    bool densLog_ = true;  // its colors, and those of the Spectrum tab
    // Draws d in the current plot (x = Hz, y = dBFS). key: changes when d changes.
    void drawDensity(AnTex& t, const void* key, const DensityImage& d);
    bool anSpecMax_ = true, anSpecMin_ = false;
    const AnaRes* anFitFor_[kAnaKinds] = {};  // the result each plot was last fitted to (issue #112)
    int anHistQty_ = 0;
    bool anHistLog_ = false;
    bool anConsSymbols_ = false, anConsDensity_ = true;
    int anPulseSel_ = -1;
    int anDetSel_ = -1;
    // The detection list stays after a click on a signal moves the view or the
    // channel (which change the region); anStale_: the region is not that of the result shown.
    bool anDetHold_ = false, anStale_ = false;
    int anIdentSel_ = 0;     // the guess whose reasons show on the Identify tab
    bool anDemHold_ = false;  // the same for a symbol on the Demodulation tab
    int anSymSel_ = -1, anErrShow_ = 0;  // the selected symbol; the error plot: 0 EVM, 1 magnitude, 2 phase
    void drawSymbolError(const AnaRes& r, float w, float h);
    int anTmplSrc_ = 0, anTmplBookmark_ = 0;  // correlation template: time markers or a bookmark
    bool anSearchView_ = false;               // search the view, else the whole segment
    double anCycloRange_ = 40;
    bool anRdMeters_ = false;  // the range-Doppler axes in m and m/s, else s and Hz
    int anRdSel_ = -1;         // the point selected in the list
    bool anViewerCursors_ = false;  // the symbol cursors on the viewer's time plots
    // The bits on the Demodulation tab (issue #151 for the raster).
    int anBitsView_ = 0;      // 0 text, 1 hexadecimal, 2 raster
    bool anBitsInvert_ = false, anBitsLsb_ = false;  // invert each bit; hexadecimal and raster: the first bit of a byte is its LSB
    int anRowBits_ = 64, anRowOffset_ = 0;           // the raster: bits in a row; the move of each row start
    char anBitsPattern_[256] = "";                   // highlighted in the raster
    bool anRowsAtPattern_ = false;                   // a row starts at each occurrence of the pattern
    int anBitsForKey_ = -1;
    const AnaRes* anBitsFor_ = nullptr;
    struct BitRaster {  // what the raster was made for, its rows and its texture
        const AnaRes* res = nullptr;
        int width = 0, offset = 0;
        bool atPattern = false, invert = false;
        std::string pattern;
        std::vector<BitRow> rows;
        std::vector<uint8_t> mark;  // 1 for the bits in an occurrence of the pattern
        size_t hits = 0;
        bool badPattern = false, fit = true;
        int64_t r0 = -1, r1 = -1;  // the texture: rows r0 to r1, g rows and gc columns in a pixel
        int g = 0, gc = 0, lsb = -1, tw = 0, th = 0;
        int64_t selBit = -1;
        ImVec2 snapA, snapB;  // the plot's frame, for the snapshot of the tab
    } anRaster_;
    void drawBitRaster(const AnaRes& r, float w, float h);
    std::string anBitsText_;
    char anBitsPath_[1024] = "~/wvt-recordings/bits.txt";
    std::string anBitsMsg_;
    bool anBitsMsgErr_ = false;

    // --- the identification on the waterfall ---
    std::unique_ptr<Worker<IdentScanReq, IdentScanRes>> idWorker_;
    std::shared_ptr<IdentScanRes> idRes_;
    bool showIdentify_ = true;       // View > Identification
    bool idWant_ = false;            // the result of the last request is wanted (not cancelled)
    int idHit_ = -1, idMenu_ = -1;   // the signals under the mouse, and under it when the menu opened

    // --- the Suppression window (issue #161) ---
    std::unique_ptr<Worker<SuppressScanReq, SuppressScanRes>> supScanWorker_;
    std::unique_ptr<Worker<SuppressRenderReq, SuppressRenderRes>> supRenderWorker_;
    bool supOpen_ = false;
    int supScope_ = 0;  // 0 view, 1 channel (the view's time, the channel's band), 2 time markers, 3 whole segment
    bool supHold_ = false;  // a click on a signal moved the view: keep the list until Update
    bool supStale_ = false;  // the scope is not that of the scan shown
    bool supSuppress_ = true;  // off: search and highlight only
    bool supHighlight_ = true;  // the matches on the waterfall
    bool supShowOthers_ = true;  // the signals that do not match, on the pictures
    bool supRenderOn_ = true;  // the true "after" picture, after the instant preview
    int supLayout_ = 0;  // 0 before and after side by side, 1 before, 2 after
    DetectParams supDetect_;
    SuppressRules supRules_;
    SuppressParams supParams_;
    std::shared_ptr<SuppressScanRes> supScan_;
    std::shared_ptr<SuppressRenderRes> supRender_;
    std::vector<int> supMatch_;  // the indices in supScan_->detect.sig of the matches
    std::vector<char> supIsMatch_;
    std::vector<SuppressBox> supBoxes_;  // their boxes: what an export suppresses
    std::vector<float> supAfter_;  // the instant "after" picture
    // What supMatch_ and supAfter_ were made for.
    const SuppressScanRes* supFor_ = nullptr;
    SuppressRules supForRules_;
    SuppressParams supForParams_;
    bool supForSuppress_ = true;
    int supSel_ = -1;
    SuppressFill supFill_;     // the rules from a signal: +/- % (and dB) and which rules
    int supFillFor_ = -1;      // the signal of the open "Rules from a signal" popup
    bool supFillOpen_ = false; // open it on this frame (a right-click in the list or on a picture)
    void drawSuppressFillPopup();
    double supLinkT0_ = 0, supLinkT1_ = 1, supLinkF0_ = 0, supLinkF1_ = 1;  // the pictures' shared axes
    AxisFmt supTFmt_{"s", &supLinkT0_, &supLinkT1_};
    const SuppressScanRes* supFitFor_ = nullptr;
    bool exSuppress_ = false;  // the export suppresses supBoxes_

    // --- audio ---
    bool auOpen_ = false;
    AudioParams au_;
    bool auFollow_ = true;  // use the viewer's channel (demod_)
    int auRange_ = 0;       // 0 from view start, 1 view, 2 time markers, 3 whole file
    bool auLoop_ = false, auFollowView_ = true;
    double auVolDb_ = -6;
    bool auMute_ = false;
    std::unique_ptr<AudioEngine> audio_;
    AudioEngine::Stats auStats_;
    std::string auErr_, auMsg_;
    std::vector<AudioDeviceInfo> auDevices_;
    bool auDevicesScanned_ = false;
    std::string auDevice_;  // "" = system default
    char auPrefix_[1024] = {};
    std::unique_ptr<WavExportJob> auExport_;
    WavExportJob::Status auExportSt_;
    float auPeakHold_ = -200;
    double auPeakAt_ = 0;
    double auPlayhead_ = NAN;  // seconds; file playback only
    bool auDragHead_ = false;
};
