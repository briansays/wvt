// The known kinds of signal for the identification: where they are, how wide
// they are, and which form they have. A frequency band shows what is allowed
// there, not what is there. So a match is "high" only when the signal also has
// the symbol rate, the subcarrier spacing or the pulse width of the entry.
#include <algorithm>
#include <cmath>
#include <utility>
#include <vector>

#include "common/ui_util.h"
#include "dsp/identify.h"

namespace {
constexpr unsigned bit(IdentForm f) { return 1u << (int)f; }
constexpr unsigned kCw = bit(IdentForm::Carrier), kAm = bit(IdentForm::AM), kFm = bit(IdentForm::FM), kOok = bit(IdentForm::OOK),
                   k2 = bit(IdentForm::FSK2), k4 = bit(IdentForm::FSK4), kB = bit(IdentForm::BPSK), kQ = bit(IdentForm::QPSK),
                   k8 = bit(IdentForm::PSK8), kQam = bit(IdentForm::QAM), kOfdm = bit(IdentForm::OFDM),
                   kNoise = bit(IdentForm::NoiseLike), kSsb = bit(IdentForm::SSB), kChirp = bit(IdentForm::Chirp),
                   kPulse = bit(IdentForm::Pulsed);

struct Known {
    const char* name;
    const char* where;
    std::vector<std::pair<double, double>> mhz;  // empty: at any frequency
    unsigned forms;
    double bwLo, bwHi;                     // Hz
    std::vector<double> rates;  // Bd; empty: not fixed
    double usefulS = 0;                    // OFDM: 1 / subcarrier spacing
    double widthLo = 0, widthHi = 0;       // pulses: s
};

const std::vector<Known>& table() {
    static const std::vector<Known> t = {
        // Broadcast
        {"AM broadcast", "worldwide", {{0.148, 0.284}, {0.52, 1.71}}, kAm | kCw, 3e3, 22e3, {}},
        {"Shortwave broadcast", "worldwide", {{2.3, 2.5}, {3.2, 3.4}, {3.9, 4.0}, {4.75, 5.06}, {5.73, 6.3}, {7.2, 7.6}, {9.25, 9.95}, {11.5, 12.2}, {13.55, 13.9}, {15.03, 15.85}, {17.45, 17.95}, {21.45, 21.85}}, kAm | kCw, 3e3, 12e3, {}},
        {"FM broadcast", "worldwide", {{87.5, 108}}, kFm | kCw, 30e3, 300e3, {}},
        {"DAB digital radio", "Europe, Asia, Australia", {{174, 240}}, kOfdm | kNoise, 1.35e6, 1.65e6, {}, 1e-3},
        {"DVB-T/T2 television", "Europe, Asia, Africa", {{174, 230}, {470, 862}}, kOfdm | kNoise, 5.2e6, 8.2e6, {}, 896e-6},
        {"ATSC 1.0 television (8-VSB)", "North America, Korea", {{54, 88}, {174, 216}, {470, 608}}, kNoise | kQam | kAm, 5.0e6, 6.1e6, {}},
        {"ATSC 3.0 television", "North America, Korea", {{54, 88}, {174, 216}, {470, 608}}, kOfdm, 5.2e6, 6.1e6, {}},
        {"Time signal (WWV, WWVH)", "North America", {{2.495, 2.505}, {4.995, 5.005}, {9.995, 10.005}, {14.995, 15.005}, {19.995, 20.005}}, kAm | kCw, 50, 6e3, {}},
        // Aircraft
        {"Aircraft voice", "worldwide", {{117.975, 137}, {225, 400}}, kAm | kCw, 2e3, 11e3, {}},
        {"Aircraft navigation (VOR, ILS)", "worldwide", {{108, 117.975}, {328.6, 335.4}}, kAm, 1e3, 25e3, {}},
        {"VDL Mode 2 aircraft data", "worldwide", {{136.6, 137}}, k8 | kQ, 9e3, 18e3, {10500}},
        {"ACARS aircraft data", "worldwide", {{129, 137}}, kAm, 3e3, 9e3, {}},
        {"ADS-B / Mode S replies", "worldwide", {{1087, 1093}}, kPulse | kOok, 0.8e6, 12e6, {1e6, 2e6}, 0, 0.3e-6, 1.2e-6},
        {"Secondary radar interrogation", "worldwide", {{1027, 1033}}, kPulse | kOok, 0.5e6, 12e6, {}, 0, 0.5e-6, 2e-6},
        {"DME / TACAN", "worldwide", {{962, 1213}}, kPulse, 0.15e6, 1.5e6, {}, 0, 2.5e-6, 5e-6},
        {"Radiosonde (weather balloon)", "worldwide", {{400.15, 406}, {1668, 1700}}, k2 | kFm, 3e3, 25e3, {2400, 4800, 9600}},
        // Ships
        {"Marine VHF voice", "worldwide", {{156, 161.95}}, kFm | kCw, 4e3, 20e3, {}},
        {"AIS (ships)", "worldwide", {{161.965, 161.985}, {162.015, 162.035}}, k2, 6e3, 20e3, {9600}},
        {"Navigation radar (X band)", "worldwide", {{9300, 9500}}, kPulse | kChirp, 1e5, 1e8, {}, 0, 3e-8, 1e-4},
        {"Radar (S band: weather, ATC, ships)", "worldwide", {{2700, 3100}}, kPulse | kChirp, 1e5, 5e7, {}, 0, 5e-8, 3e-4},
        {"Radar (L band: air surveillance)", "worldwide", {{1215, 1400}}, kPulse | kChirp, 1e5, 1e7, {}, 0, 3e-7, 1e-3},
        {"Radar (C band: weather)", "worldwide", {{5250, 5725}}, kPulse | kChirp, 1e5, 5e7, {}, 0, 5e-8, 3e-4},
        // Satellites
        {"Meteor-M weather satellite (LRPT)", "worldwide", {{137, 138}}, kQ, 70e3, 150e3, {72e3, 80e3}},
        {"Iridium satellite phone", "worldwide", {{1616, 1626.5}}, kQ | kB, 22e3, 45e3, {25e3}},
        // Land mobile
        {"Weather radio (NOAA, Canada)", "North America", {{162.395, 162.555}}, kFm | kCw, 3e3, 20e3, {}},
        {"FM two-way radio", "worldwide", {{29, 50}, {66, 88}, {136, 174}, {400, 512}, {806, 870}}, kFm | kCw, 4e3, 20e3, {}},
        {"Amateur FM voice", "worldwide", {{28, 29.7}, {50, 54}, {144, 148}, {222, 225}, {420, 450}}, kFm | kCw, 4e3, 20e3, {}},
        {"FRS / GMRS radio", "North America", {{462.54, 462.74}, {467.54, 467.74}}, kFm | kCw, 4e3, 20e3, {}},
        {"PMR446 radio", "Europe", {{446, 446.2}}, kFm | kCw | k4, 4e3, 15e3, {}},
        {"DMR, P25 Phase 1 or similar digital voice", "worldwide", {{136, 174}, {380, 512}, {764, 941}}, k4, 5e3, 15e3, {4800}},
        {"NXDN / dPMR digital voice (6.25 kHz)", "worldwide", {{136, 174}, {380, 512}}, k4, 2e3, 7e3, {2400}},
        {"D-STAR digital voice", "worldwide", {{144, 148}, {420, 450}, {1240, 1300}}, k2, 3e3, 8e3, {4800}},
        {"TETRA", "Europe, Asia", {{380, 470}, {806, 871}, {915, 933}}, kQ | k8, 17e3, 28e3, {18000}},
        {"POCSAG pager", "worldwide", {{137, 174}, {439, 470}, {929, 932}}, k2, 6e3, 20e3, {512, 1200, 2400}},
        {"FLEX pager", "worldwide", {{137, 174}, {450, 470}, {929, 932}}, k2 | k4, 6e3, 20e3, {1600, 3200}},
        // HF
        {"SSB voice", "worldwide", {{1.6, 30}}, kSsb, 1.5e3, 4e3, {}},
        {"Morse code", "worldwide", {{1.8, 30}, {50, 50.1}, {144, 144.15}}, kOok | kCw, 5, 600, {}},
        {"Radioteletype (RTTY)", "worldwide", {{1.8, 30}}, k2, 100, 1.2e3, {45.45, 50, 75, 100}},
        {"PSK31", "worldwide", {{1.8, 30}}, kB | kQ, 25, 80, {31.25}},
        // Short range and IoT
        {"Remote control, key fob, sensor (433 MHz)", "worldwide", {{433.05, 434.79}}, kOok | k2, 1e3, 500e3, {}},
        {"Remote control, key fob, tire sensor (315 MHz)", "North America, Asia", {{303, 320}}, kOok | k2, 1e3, 500e3, {}},
        {"Short-range device (868 MHz)", "Europe", {{863, 870}}, kOok | k2, 1e3, 600e3, {}},
        {"ISM device (915 MHz)", "Americas, Australia", {{902, 928}}, kOok | k2, 1e3, 1.5e6, {}},
        {"LoRa", "worldwide", {{433.05, 434.79}, {470, 510}, {863, 870}, {902, 928}, {2400, 2484}}, kChirp, 100e3, 560e3, {}},
        {"Bluetooth / Bluetooth LE", "worldwide", {{2401, 2481}}, k2, 0.6e6, 2.6e6, {1e6, 2e6}},
        {"Zigbee / Thread (802.15.4)", "worldwide", {{2404, 2481}}, k2 | kQ | kB, 1.5e6, 3.5e6, {2e6, 1e6}},
        {"DECT cordless phone", "worldwide", {{1880, 1930}}, k2, 0.9e6, 2e6, {1.152e6}},
        {"Wi-Fi (802.11 OFDM)", "worldwide", {{2400, 2484}, {5150, 5895}, {5925, 7125}}, kOfdm | kNoise, 15e6, 170e6, {}, 3.2e-6},
        {"Wi-Fi 6/7 (802.11ax/be)", "worldwide", {{2400, 2484}, {5150, 5895}, {5925, 7125}}, kOfdm, 15e6, 330e6, {}, 12.8e-6},
        // Cellular
        {"GSM", "worldwide", {{869, 894}, {925, 960}, {1805, 1880}, {1930, 1990}, {824, 849}, {880, 915}, {1710, 1785}, {1850, 1910}}, k2 | kQ | kB, 150e3, 320e3, {270833.3}},
        {"UMTS (3G)", "worldwide", {{869, 894}, {925, 960}, {1930, 1990}, {2110, 2170}}, kNoise | kQ | kQam, 3.6e6, 5e6, {3.84e6}},
        {"LTE or 5G downlink", "worldwide", {{617, 652}, {717, 821}, {852, 894}, {925, 960}, {1452, 1496}, {1805, 1880}, {1930, 2020}, {2110, 2200}, {2300, 2400}, {2496, 2690}, {3300, 3800}}, kOfdm | kNoise, 1e6, 100e6, {}, 66.667e-6},
        {"5G (30 kHz subcarriers)", "worldwide", {{2496, 2690}, {3300, 4200}, {4400, 5000}}, kOfdm, 5e6, 100e6, {}, 33.333e-6},
    };
    return t;
}
bool close(double a, double b, double rel) { return std::isfinite(a) && std::abs(a - b) <= rel * b; }
}  // namespace

void identifyKnown(IdentRes& out, bool haveCenter) {
    out.matches.clear();
    const IdentFeatures& f = out.feat;
    if (out.forms.empty()) return;
    if (!haveCenter)
        out.notes.push_back("The center frequency is not known, so only signals with a known symbol rate or subcarrier spacing are compared.");
    for (const Known& k : table()) {
        // The form: the best guess that the entry can have.
        const IdentGuess* g = nullptr;
        for (const IdentGuess& q : out.forms)
            if (k.forms & bit(q.form)) {
                g = &q;
                break;
            }
        if (!g) continue;
        const bool data = bit(g->form) & (kOok | k2 | k4 | kB | kQ | k8 | kQam);
        IdentMatch m;
        m.name = k.name;
        m.where = k.where;
        bool print = false;  // a value that few other signals have
        double s = g->score;
        if (haveCenter) {
            const std::pair<double, double>* at = nullptr;
            for (const auto& b : k.mhz)
                if (f.centerHz >= b.first * 1e6 && f.centerHz <= b.second * 1e6) at = &b;
            if (!at) continue;
            m.why.push_back(fmtSI(f.centerHz, "Hz", 7) + " is in " + fmtSI(at->first * 1e6, "Hz", 6) + " to " + fmtSI(at->second * 1e6, "Hz", 6));
            // A narrow allocation says more than a wide one.
            if (at->second - at->first > 20) s *= 0.9;
        }
        m.why.push_back(std::string("the form fits (") + identFormName(g->form) + ", " + identLevelName(g->level) + ")");
        // The band: outside of it by half is too much. A carrier can be a pause in the modulation.
        if (g->form == IdentForm::Carrier && !(k.forms & kOok)) {
            s *= 0.45;
            m.why.push_back("only a carrier now, as in a pause");
        } else {
            const double w = f.bwHz < k.bwLo ? k.bwLo / f.bwHz : f.bwHz > k.bwHi ? f.bwHz / k.bwHi : 1;
            s *= identGrade(w, 1.6, 1.0);
            if (w == 1) m.why.push_back("the bandwidth fits (" + fmtSI(f.bwHz, "Hz", 3) + ")");
        }
        if (k.rates.size() && data) {
            const auto r = std::find_if(k.rates.begin(), k.rates.end(), [&](double v) { return close(f.rate, v, 0.01); });
            if (r == k.rates.end()) {
                s *= 0.15;
            } else {
                print = true;
                m.why.push_back("the symbol rate fits (" + fmtSI(*r, "Bd", 6) + ")");
            }
        }
        if (k.usefulS > 0 && g->form == IdentForm::OFDM) {
            if (close(f.ofdmUsefulS, k.usefulS, 0.01)) {
                print = true;
                m.why.push_back("the subcarrier spacing fits (" + fmtSI(1 / k.usefulS, "Hz", 4) + ")");
            } else {
                s *= 0.15;
            }
        }
        if (k.widthHi > 0 && g->form == IdentForm::Pulsed) {
            if (f.widthS >= k.widthLo && f.widthS <= k.widthHi) m.why.push_back("the pulse width fits (" + fmtSI(f.widthS, "s", 3) + ")");
            else s *= 0.2;
        }
        if (!haveCenter && !print) continue;
        if (!haveCenter) s *= 0.6;
        m.score = s * (print ? 1 : 0.7);
        if (m.score < 0.12) continue;
        m.level = identLevelOf(m.score);
        out.matches.push_back(std::move(m));
    }
    std::stable_sort(out.matches.begin(), out.matches.end(), [](const IdentMatch& a, const IdentMatch& b) { return a.score > b.score; });
    if (out.matches.size() > 6) out.matches.resize(6);
}
