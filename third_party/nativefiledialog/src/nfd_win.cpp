/*
  Native File Dialog: the Windows back end, written for wvt
  (docs/design/windows-port-plan.md, 6.3). It is not the upstream nfd_win.cpp:
  wvt builds without network access, and it needs only this part of the API.
  Same licence as the rest of this folder (zlib, LICENSE).

  It uses the COM file dialogs of Windows Vista and later (IFileOpenDialog,
  IFileSaveDialog). The paths in and out are UTF-8.

  Filter list (as in nfd.h): "ext1,ext2;ext3" is two filters, the first with
  two extensions. "All files" is always the last filter.
 */

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <shobjidl.h>

#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

#include "nfd_common.h"

namespace {

std::wstring widen(const char* s) {
    if (!s || !*s) return {};
    const int n = MultiByteToWideChar(CP_UTF8, 0, s, -1, nullptr, 0);
    if (n <= 1) return {};
    std::wstring w((size_t)n - 1, L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s, -1, w.data(), n);
    return w;
}

std::string narrow(const wchar_t* s) {
    if (!s || !*s) return {};
    const int n = WideCharToMultiByte(CP_UTF8, 0, s, -1, nullptr, 0, nullptr, nullptr);
    if (n <= 1) return {};
    std::string o((size_t)n - 1, '\0');
    WideCharToMultiByte(CP_UTF8, 0, s, -1, o.data(), n, nullptr, nullptr);
    return o;
}

// A copy for the caller, who frees it with free() (NFDi_Malloc is malloc).
nfdchar_t* copyOut(const std::string& s) {
    auto* p = static_cast<nfdchar_t*>(NFDi_Malloc(s.size() + 1));
    if (p) memcpy(p, s.c_str(), s.size() + 1);
    return p;
}

// COM for this thread. RPC_E_CHANGED_MODE: the thread already uses COM in
// another mode, and the dialogs still work.
struct ComScope {
    HRESULT hr;
    ComScope() : hr(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)) {}
    ~ComScope() {
        if (SUCCEEDED(hr)) CoUninitialize();
    }
    bool ok() const { return SUCCEEDED(hr) || hr == RPC_E_CHANGED_MODE; }
};

template <class T>
struct Ptr {
    T* p = nullptr;
    ~Ptr() {
        if (p) p->Release();
    }
    T** put() { return &p; }
    T* operator->() const { return p; }
    explicit operator bool() const { return p != nullptr; }
};

// The filter specs. The strings must stay valid while the dialog is open.
struct Filters {
    std::vector<std::wstring> names, specs;
    std::vector<COMDLG_FILTERSPEC> list;

    explicit Filters(const nfdchar_t* filterList) {
        if (filterList && *filterList) {
            std::string all = filterList;
            size_t a = 0;
            while (a <= all.size()) {
                size_t b = all.find(';', a);
                if (b == std::string::npos) b = all.size();
                const std::string one = all.substr(a, b - a);
                if (!one.empty()) {
                    std::wstring spec, name;
                    size_t c = 0;
                    while (c <= one.size()) {
                        size_t e = one.find(',', c);
                        if (e == std::string::npos) e = one.size();
                        const std::wstring ext = widen(one.substr(c, e - c).c_str());
                        if (!ext.empty()) {
                            if (!spec.empty()) {
                                spec += L";";
                                name += L", ";
                            }
                            spec += L"*." + ext;
                            name += ext;
                        }
                        c = e + 1;
                    }
                    if (!spec.empty()) {
                        names.push_back(name);
                        specs.push_back(spec);
                    }
                }
                a = b + 1;
            }
        }
        names.push_back(L"All files");
        specs.push_back(L"*.*");
        for (size_t i = 0; i < names.size(); ++i) list.push_back({names[i].c_str(), specs[i].c_str()});
    }
};

// The folder to start in and, for a save dialog, the file name. A path that
// is not a folder opens the folder it is in (as the wvt patch of nfd_cocoa.m).
void setDefaultPath(IFileDialog* dialog, const nfdchar_t* defaultPath, bool save) {
    std::wstring p = widen(defaultPath);
    if (p.empty()) return;
    for (wchar_t& c : p)
        if (c == L'/') c = L'\\';
    std::wstring folder = p, name;
    const DWORD attrs = GetFileAttributesW(p.c_str());
    if (attrs == INVALID_FILE_ATTRIBUTES || !(attrs & FILE_ATTRIBUTE_DIRECTORY)) {
        const size_t s = p.find_last_of(L'\\');
        if (s != std::wstring::npos) {
            folder = p.substr(0, s == 2 && p[1] == L':' ? 3 : s);  // "C:\x" -> "C:\"
            name = p.substr(s + 1);
        } else {
            folder.clear();
            name = p;
        }
    }
    while (folder.size() > 3 && folder.back() == L'\\') folder.pop_back();
    if (!folder.empty()) {
        Ptr<IShellItem> item;
        if (SUCCEEDED(SHCreateItemFromParsingName(folder.c_str(), nullptr, IID_PPV_ARGS(item.put()))))
            dialog->SetFolder(item.p);
    }
    if (save && !name.empty()) dialog->SetFileName(name.c_str());
}

std::string itemPath(IShellItem* item) {
    PWSTR w = nullptr;
    if (FAILED(item->GetDisplayName(SIGDN_FILESYSPATH, &w)) || !w) return {};
    std::string s = narrow(w);
    CoTaskMemFree(w);
    return s;
}

// The dialog is modal to the active window of wvt.
HWND owner() { return GetActiveWindow(); }

nfdresult_t showResult(HRESULT hr) {
    if (hr == HRESULT_FROM_WIN32(ERROR_CANCELLED)) return NFD_CANCEL;
    if (FAILED(hr)) {
        NFDi_SetError("the file dialog failed");
        return NFD_ERROR;
    }
    return NFD_OKAY;
}

nfdresult_t single(bool save, bool folder, const nfdchar_t* filterList, const nfdchar_t* defaultPath,
                   nfdchar_t** outPath) {
    *outPath = nullptr;
    ComScope com;
    if (!com.ok()) {
        NFDi_SetError("COM did not start");
        return NFD_ERROR;
    }
    Ptr<IFileDialog> dialog;
    const HRESULT hr = save ? CoCreateInstance(CLSID_FileSaveDialog, nullptr, CLSCTX_ALL, IID_PPV_ARGS(dialog.put()))
                            : CoCreateInstance(CLSID_FileOpenDialog, nullptr, CLSCTX_ALL, IID_PPV_ARGS(dialog.put()));
    if (FAILED(hr)) {
        NFDi_SetError("cannot make the file dialog");
        return NFD_ERROR;
    }
    Filters filters(filterList);
    if (!folder) dialog->SetFileTypes((UINT)filters.list.size(), filters.list.data());
    DWORD opts = 0;
    dialog->GetOptions(&opts);
    opts |= FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
    if (folder) opts |= FOS_PICKFOLDERS;
    // wvt asks before it replaces a file (as with zenity): no second question.
    if (save) opts &= ~(DWORD)FOS_OVERWRITEPROMPT;
    else opts |= FOS_PATHMUSTEXIST | (folder ? 0 : FOS_FILEMUSTEXIST);
    dialog->SetOptions(opts);
    setDefaultPath(dialog.p, defaultPath, save);

    const nfdresult_t r = showResult(dialog->Show(owner()));
    if (r != NFD_OKAY) return r;
    Ptr<IShellItem> item;
    if (FAILED(dialog->GetResult(item.put()))) {
        NFDi_SetError("the file dialog gave no path");
        return NFD_ERROR;
    }
    const std::string path = itemPath(item.p);
    if (path.empty()) {
        NFDi_SetError("the selected item is not a file system path");
        return NFD_ERROR;
    }
    *outPath = copyOut(path);
    return *outPath ? NFD_OKAY : NFD_ERROR;
}

}  // namespace

extern "C" {

nfdresult_t NFD_OpenDialog(const nfdchar_t* filterList, const nfdchar_t* defaultPath, nfdchar_t** outPath) {
    return single(false, false, filterList, defaultPath, outPath);
}

nfdresult_t NFD_SaveDialog(const nfdchar_t* filterList, const nfdchar_t* defaultPath, nfdchar_t** outPath) {
    return single(true, false, filterList, defaultPath, outPath);
}

nfdresult_t NFD_PickFolder(const nfdchar_t* defaultPath, nfdchar_t** outPath) {
    return single(false, true, nullptr, defaultPath, outPath);
}

nfdresult_t NFD_OpenDialogMultiple(const nfdchar_t* filterList, const nfdchar_t* defaultPath, nfdpathset_t* outPaths) {
    memset(outPaths, 0, sizeof *outPaths);
    ComScope com;
    if (!com.ok()) {
        NFDi_SetError("COM did not start");
        return NFD_ERROR;
    }
    Ptr<IFileOpenDialog> dialog;
    if (FAILED(CoCreateInstance(CLSID_FileOpenDialog, nullptr, CLSCTX_ALL, IID_PPV_ARGS(dialog.put())))) {
        NFDi_SetError("cannot make the file dialog");
        return NFD_ERROR;
    }
    Filters filters(filterList);
    dialog->SetFileTypes((UINT)filters.list.size(), filters.list.data());
    DWORD opts = 0;
    dialog->GetOptions(&opts);
    dialog->SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST |
                       FOS_PATHMUSTEXIST);
    setDefaultPath(dialog.p, defaultPath, false);

    const nfdresult_t r = showResult(dialog->Show(owner()));
    if (r != NFD_OKAY) return r;
    Ptr<IShellItemArray> items;
    DWORD count = 0;
    if (FAILED(dialog->GetResults(items.put())) || FAILED(items->GetCount(&count)) || count == 0) {
        NFDi_SetError("the file dialog gave no paths");
        return NFD_ERROR;
    }
    // nfdpathset_t: the paths one after the other, each with its 0 byte.
    std::vector<std::string> paths;
    size_t bytes = 0;
    for (DWORD i = 0; i < count; ++i) {
        Ptr<IShellItem> item;
        if (FAILED(items->GetItemAt(i, item.put()))) continue;
        std::string p = itemPath(item.p);
        if (p.empty()) continue;
        bytes += p.size() + 1;
        paths.push_back(std::move(p));
    }
    if (paths.empty()) {
        NFDi_SetError("the selected items are not file system paths");
        return NFD_ERROR;
    }
    outPaths->buf = static_cast<nfdchar_t*>(NFDi_Malloc(bytes));
    outPaths->indices = static_cast<size_t*>(NFDi_Malloc(sizeof(size_t) * paths.size()));
    if (!outPaths->buf || !outPaths->indices) {
        free(outPaths->buf);  // not NFDi_Free: it asserts on a null pointer
        free(outPaths->indices);
        memset(outPaths, 0, sizeof *outPaths);
        return NFD_ERROR;
    }
    size_t at = 0;
    for (size_t i = 0; i < paths.size(); ++i) {
        outPaths->indices[i] = at;
        memcpy(outPaths->buf + at, paths[i].c_str(), paths[i].size() + 1);
        at += paths[i].size() + 1;
    }
    outPaths->count = paths.size();
    return NFD_OKAY;
}

}  // extern "C"
