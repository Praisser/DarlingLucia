# Save as: D:\gta 6 recomp\scripts\Distill-DarlingLuciaSamply.ps1
param(
    [Parameter(Mandatory = $true)][string]$ProfilePath,
    [int]$TargetPid = 0,
    [string]$ProcessFilter = "DarlingLucia",
    [string]$OutPath = ""
)

$ErrorActionPreference = "Stop"
if (-not (Test-Path $ProfilePath)) { throw "Profile not found: $ProfilePath" }
if ([string]::IsNullOrWhiteSpace($OutPath)) {
    $OutPath = Join-Path ([Environment]::GetFolderPath("Desktop")) ("DarlingLucia_SamplyDigest_{0}.txt" -f (Get-Date -Format "yyyyMMdd_HHmmss"))
}

$code = @'
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;

public static class SamplyDistillerV2
{
    private sealed class Json
    {
        private readonly string s; private int i;
        private Json(string src) { s = src; }
        public static object Parse(string src) { return new Json(src).Val(); }
        private void Ws() { while (i < s.Length && s[i] <= ' ') i++; }
        private object Val() {
            Ws(); if (i >= s.Length) return null;
            char c = s[i];
            if (c == '{') return Obj();
            if (c == '[') return Arr();
            if (c == '"') return Str();
            if (c == 't') { i += 4; return true; }
            if (c == 'f') { i += 5; return false; }
            if (c == 'n') { i += 4; return null; }
            int st = i; if (s[i] == '-') i++;
            while (i < s.Length && ((s[i] >= '0' && s[i] <= '9') || s[i] == '.' || s[i] == 'e' || s[i] == 'E' || s[i] == '+' || s[i] == '-')) i++;
            double d; double.TryParse(s.Substring(st, i - st), NumberStyles.Float, CultureInfo.InvariantCulture, out d);
            return d;
        }
        private Dictionary<string, object> Obj() {
            i++; var d = new Dictionary<string, object>(); Ws();
            if (i < s.Length && s[i] == '}') { i++; return d; }
            while (i < s.Length) {
                Ws(); string k = Str(); Ws(); if (i < s.Length && s[i] == ':') i++;
                d[k] = Val(); Ws();
                if (i < s.Length && s[i] == ',') { i++; continue; }
                if (i < s.Length && s[i] == '}') i++;
                break;
            }
            return d;
        }
        private List<object> Arr() {
            i++; var a = new List<object>(); Ws();
            if (i < s.Length && s[i] == ']') { i++; return a; }
            while (i < s.Length) {
                a.Add(Val()); Ws();
                if (i < s.Length && s[i] == ',') { i++; continue; }
                if (i < s.Length && s[i] == ']') i++;
                break;
            }
            return a;
        }
        private string Str() {
            i++; int st = i;
            while (i < s.Length && s[i] != '"' && s[i] != '\\') i++;
            if (i < s.Length && s[i] == '"') { string fast = s.Substring(st, i - st); i++; return fast; }
            var sb = new StringBuilder(s.Substring(st, i - st));
            while (i < s.Length) {
                char c = s[i++]; if (c == '"') break;
                if (c == '\\' && i < s.Length) {
                    char e = s[i++];
                    if (e == 'u' && i + 4 <= s.Length) {
                        int u; if (int.TryParse(s.Substring(i, 4), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out u)) sb.Append((char)u);
                        i += 4;
                    } else sb.Append(e == 'n' ? '\n' : e == 'r' ? '\r' : e == 't' ? '\t' : e);
                } else sb.Append(c);
            }
            return sb.ToString();
        }
    }

    private sealed class Sym { public long Rva, Size; public string Name; }
    private sealed class Fn { public string Mod, Name; public double WallS, WallI, CpuS, CpuI; }
    private sealed class Thr { public string Tid, Name; public double Wall, Cpu; public Dictionary<string, Fn> Fns = new Dictionary<string, Fn>(); }

    private static string ReadAuto(string path) {
        byte[] h = new byte[2];
        using (var fs = File.OpenRead(path)) {
            bool gz = fs.Read(h, 0, 2) == 2 && h[0] == 0x1F && h[1] == 0x8B;
            fs.Position = 0;
            using (var sr = new StreamReader(gz ? (Stream)new GZipStream(fs, CompressionMode.Decompress) : fs, Encoding.UTF8))
                return sr.ReadToEnd();
        }
    }
    private static Dictionary<string, object> O(object x) { return x as Dictionary<string, object>; }
    private static List<object> A(object x) { return x as List<object>; }
    private static object G(Dictionary<string, object> d, string k) { object v; return (d != null && d.TryGetValue(k, out v)) ? v : null; }
    private static string S(Dictionary<string, object> d, string k) { object v = G(d, k); return v == null ? "" : Convert.ToString(v, CultureInfo.InvariantCulture); }
    private static double D(object x, double def) { if (x is double) return (double)x; double v; return (x != null && double.TryParse(Convert.ToString(x, CultureInfo.InvariantCulture), NumberStyles.Float, CultureInfo.InvariantCulture, out v)) ? v : def; }
    private static int I(object x, int def) { return (x is double) ? (int)(double)x : (int)D(x, def); }
    private static string Cut(string s, int n) { return string.IsNullOrEmpty(s) ? "<unknown>" : (s.Length <= n ? s : s.Substring(0, n - 3) + "..."); }

    private static Dictionary<string, List<Sym>> LoadSyms(string p, out string used) {
        used = "inline";
        var map = new Dictionary<string, List<Sym>>(StringComparer.OrdinalIgnoreCase);
        var cands = new List<string>();
        if (p.EndsWith(".json.gz", StringComparison.OrdinalIgnoreCase)) {
            cands.Add(p.Substring(0, p.Length - 3) + ".syms.json");
            cands.Add(p.Substring(0, p.Length - 8) + ".syms.json");
        } else if (p.EndsWith(".json", StringComparison.OrdinalIgnoreCase)) {
            cands.Add(p + ".syms.json");
            cands.Add(p.Substring(0, p.Length - 5) + ".syms.json");
        }
        string f = cands.FirstOrDefault(File.Exists);
        if (f == null) return map;
        used = Path.GetFileName(f);
        var root = O(Json.Parse(ReadAuto(f)));
        var st = A(G(root, "string_table")); var data = A(G(root, "data"));
        if (st == null || data == null) return map;
        string[] strs = st.Select(x => x == null ? "" : x.ToString()).ToArray();
        foreach (object item in data) {
            var lo = O(item); var tbl = A(G(lo, "symbol_table"));
            if (tbl == null || tbl.Count == 0) continue;
            var list = new List<Sym>(tbl.Count);
            foreach (object row in tbl) {
                var ro = O(row); var ra = A(row);
                if (ro != null) {
                    int si = I(G(ro, "symbol"), -1);
                    if (si >= 0 && si < strs.Length)
                        list.Add(new Sym { Rva = (long)D(G(ro, "rva"), 0), Size = (long)D(G(ro, "size"), 0), Name = strs[si] });
                } else if (ra != null && ra.Count >= 2) {
                    int si = I(ra[1], -1);
                    if (si >= 0 && si < strs.Length)
                        list.Add(new Sym { Rva = (long)D(ra[0], 0), Size = 0, Name = strs[si] });
                }
            }
            list.Sort(delegate(Sym a, Sym b) { return a.Rva.CompareTo(b.Rva); });
            map[S(lo, "debug_name") + "|" + S(lo, "breakpad_id")] = list;
        }
        return map;
    }

    private static string Lookup(List<Sym> list, long rva) {
        if (list == null || list.Count == 0 || rva < 0) return null;
        int lo = 0, hi = list.Count - 1, best = -1;
        while (lo <= hi) { int m = (lo + hi) >> 1; if (list[m].Rva <= rva) { best = m; lo = m + 1; } else hi = m - 1; }
        if (best < 0) return null;
        Sym e = list[best];
        return (e.Size > 0 && rva >= e.Rva + e.Size) ? null : e.Name;
    }

    private static string Subsys(string mod, string fn) {
        string m = (mod ?? "").ToLowerInvariant(), f = (fn ?? "").ToLowerInvariant();
        if (m.Contains("larp-image")) return "Guest RAGE (larp-image)";
        if (m.Contains("nvwgf2um") || m.Contains("nvgpucomp") || m.Contains("d3d12") || m.Contains("dxgi")) return "GPU Driver & D3D12";
        if (m.Contains("ntdll") || m.Contains("kernelbase") || m.Contains("kernel32") || m.Contains("ntoskrnl") || m.Contains("win32u") || m.Contains("ucrtbase")) return "Windows OS / Kernel / Waits";
        if (m.Contains("darlinglucia")) {
            if (f.Contains("opus") || f.Contains("celt") || f.Contains("silk") || f.Contains("modules::apu")) return "Host: Audio / Opus (APU)";
            if (f.Contains("libdeflate") || f.Contains("zlib_rs") || f.Contains("bcpack") || f.Contains("dstorage")) return "Host: DirectStorage / Decompress";
            if (f.Contains("modules::audio") || f.Contains("modules::dsp") || f.Contains("xma")) return "Host: Audio / XMA / DSP";
            if (f.Contains("larp_gpu::list::thin")) return "Host: larp-gpu::list::thin";
            if (f.Contains("larp_gpu::draw")) return "Host: larp-gpu::draw";
            if (f.Contains("larp_gpu::descriptor")) return "Host: larp-gpu::descriptor";
            if (f.Contains("larp_gpu::barriers")) return "Host: larp-gpu::barriers";
            if (f.Contains("larp_gpu::shadow") || f.Contains("safecopy") || f.Contains("heapfeed") || f.Contains("read_in_place")) return "Host: larp-gpu::shadow/copy/feed";
            if (f.Contains("larp_gpu::host")) return "Host: larp-gpu::host";
            if (f.Contains("larp_gpu")) return "Host: larp-gpu (other)";
            if (f.Contains("larp_hle")) return "Host: larp-hle (other)";
            return "Host: DarlingLucia.exe (other)";
        }
        return "Other DLLs";
    }

    public static string Distill(string path, int targetPid, string filter) {
        string sidecar; var syms = LoadSyms(path, out sidecar);
        var root = O(Json.Parse(ReadAuto(path)));
        var meta = O(G(root, "meta"));
        var libs = A(G(root, "libs")) ?? new List<object>();
        var sh = O(G(root, "shared"));
        var shStrs = A(G(sh, "stringArray"));
        var threads = A(G(root, "threads")) ?? new List<object>();

        string[] lName = new string[libs.Count];
        List<Sym>[] lSym = new List<Sym>[libs.Count];
        for (int i = 0; i < libs.Count; i++) {
            var lo = O(libs[i]); lName[i] = S(lo, "name");
            List<Sym> s; if (syms.TryGetValue(S(lo, "debugName") + "|" + S(lo, "breakpadId"), out s)) lSym[i] = s;
        }

        var rx = new Regex(filter, RegexOptions.IgnoreCase);
        var procs = new Dictionary<string, int>();
        var picked = new List<Dictionary<string, object>>();
        foreach (object to in threads) {
            var t = O(to); if (t == null) continue;
            string pn = S(t, "processName"), pid = S(t, "pid"), pk = pn + " (PID " + pid + ")";
            int cnt; procs.TryGetValue(pk, out cnt); procs[pk] = cnt + 1;
            bool ok = targetPid > 0 ? (pid == targetPid.ToString(CultureInfo.InvariantCulture))
                                    : (rx.IsMatch(pn) && pn.IndexOf("launcher", StringComparison.OrdinalIgnoreCase) < 0);
            if (ok) picked.Add(t);
        }

        var gFns = new Dictionary<string, Fn>();
        var subCpu = new Dictionary<string, double>();
        var subWall = new Dictionary<string, double>();
        var guest = new Dictionary<string, double>();
        var tStats = new List<Thr>();
        double totW = 0, totC = 0, tMin = double.MaxValue, tMax = double.MinValue;
        long okSym = 0, hexSym = 0; bool hasCpu = false;

        foreach (var t in picked) {
            var smp = O(G(t, "samples")); var st = A(G(smp, "stack"));
            if (st == null || st.Count == 0) continue;
            var wt = A(G(smp, "weight")); var cd = A(G(smp, "threadCPUDelta"));
            var tm = A(G(smp, "time")); var td = A(G(smp, "timeDelta"));
            if (tm != null && tm.Count > 0) { tMin = Math.Min(tMin, D(tm[0], 0)); tMax = Math.Max(tMax, D(tm[tm.Count - 1], 0)); }
            else if (td != null && td.Count > 0) { double a = 0; for (int k = 0; k < td.Count; k++) a += D(td[k], 0); tMin = Math.Min(tMin, 0); tMax = Math.Max(tMax, a); }

            var strs = (A(G(t, "stringArray")) ?? shStrs ?? new List<object>()).Select(x => x == null ? "" : x.ToString()).ToArray();
            var stT = O(G(t, "stackTable")) ?? O(G(sh, "stackTable"));
            var frT = O(G(t, "frameTable")) ?? O(G(sh, "frameTable"));
            var fnT = O(G(t, "funcTable")) ?? O(G(sh, "funcTable"));
            var rsT = O(G(t, "resourceTable")) ?? O(G(sh, "resourceTable"));
            var sFr = A(G(stT, "frame")); var sPr = A(G(stT, "prefix"));
            var fFn = A(G(frT, "func")); var fAd = A(G(frT, "address"));
            var fnNm = A(G(fnT, "name")); var fnRs = A(G(fnT, "resource")); var rLb = A(G(rsT, "lib"));
            if (sFr == null || fFn == null || fnNm == null) continue;

            int fc = fFn.Count; string[] fMod = new string[fc], fName = new string[fc];
            for (int fi = 0; fi < fc; fi++) {
                int fni = I(fFn[fi], -1), li = -1; string nm = "";
                if (fni >= 0 && fni < fnNm.Count) {
                    int sni = I(fnNm[fni], -1); if (sni >= 0 && sni < strs.Length) nm = strs[sni];
                    if (fnRs != null && rLb != null && fni < fnRs.Count) { int ri = I(fnRs[fni], -1); if (ri >= 0 && ri < rLb.Count) li = I(rLb[ri], -1); }
                }
                string mod = (li >= 0 && li < lName.Length) ? lName[li] : "<unknown>";
                if ((string.IsNullOrEmpty(nm) || nm.StartsWith("0x")) && li >= 0 && li < lSym.Length && lSym[li] != null && fAd != null && fi < fAd.Count) {
                    string sym = Lookup(lSym[li], (long)D(fAd[fi], -1)); if (!string.IsNullOrEmpty(sym)) nm = sym;
                }
                fMod[fi] = mod; fName[fi] = string.IsNullOrEmpty(nm) ? "<unknown>" : nm;
            }

            var ts = new Thr { Tid = S(t, "tid"), Name = S(t, "name") };
            var seen = new HashSet<string>();
            for (int si = 0; si < st.Count; si++) {
                int idx = I(st[si], -1); if (idx < 0 || idx >= sFr.Count) continue;
                double w = (wt != null && si < wt.Count) ? Math.Max(D(wt[si], 1), 1) : 1;
                double cw = w; if (cd != null && si < cd.Count) { hasCpu = true; cw = Math.Max(D(cd[si], 0), 0); }
                ts.Wall += w; ts.Cpu += cw; totW += w; totC += cw;

                int lf = I(sFr[idx], -1);
                if (lf >= 0 && lf < fc) {
                    string mod = fMod[lf], nm = fName[lf], k = mod + "!" + nm;
                    if (nm.StartsWith("0x")) hexSym++; else okSym++;
                    Fn gf; if (!gFns.TryGetValue(k, out gf)) { gf = new Fn { Mod = mod, Name = nm }; gFns[k] = gf; }
                    gf.WallS += w; gf.CpuS += cw;
                    Fn tf; if (!ts.Fns.TryGetValue(k, out tf)) { tf = new Fn { Mod = mod, Name = nm }; ts.Fns[k] = tf; }
                    tf.WallS += w; tf.CpuS += cw;
                    string sub = Subsys(mod, nm); double v;
                    subCpu.TryGetValue(sub, out v); subCpu[sub] = v + cw;
                    subWall.TryGetValue(sub, out v); subWall[sub] = v + w;
                    if (mod.IndexOf("larp-image", StringComparison.OrdinalIgnoreCase) >= 0) { guest.TryGetValue(nm, out v); guest[nm] = v + cw; }
                }
                seen.Clear(); int cur = idx, g = 0;
                while (cur >= 0 && cur < sFr.Count && g++ < 512) {
                    int fi = I(sFr[cur], -1);
                    if (fi >= 0 && fi < fc) {
                        string k = fMod[fi] + "!" + fName[fi];
                        if (seen.Add(k)) {
                            Fn gf; if (!gFns.TryGetValue(k, out gf)) { gf = new Fn { Mod = fMod[fi], Name = fName[fi] }; gFns[k] = gf; }
                            gf.WallI += w; gf.CpuI += cw;
                            Fn tf; if (!ts.Fns.TryGetValue(k, out tf)) { tf = new Fn { Mod = fMod[fi], Name = fName[fi] }; ts.Fns[k] = tf; }
                            tf.WallI += w; tf.CpuI += cw;
                        }
                    }
                    if (sPr == null || cur >= sPr.Count || sPr[cur] == null) break;
                    cur = I(sPr[cur], -1);
                }
            }
            if (ts.Wall > 0) tStats.Add(ts);
        }

        var sb = new StringBuilder();
        double dur = (tMax > tMin && tMin < double.MaxValue) ? (tMax - tMin) / 1000.0 : 0;
        double cDen = (hasCpu && totC > 0) ? totC : Math.Max(totW, 1), wDen = Math.Max(totW, 1);
        double symPct = (okSym + hexSym) > 0 ? 100.0 * okSym / (okSym + hexSym) : 0;
        sb.AppendLine("=== DARLINGLUCIA SAMPLY CPU PROFILE DIGEST ===");
        sb.AppendLine(string.Format("Profile : {0} | Symbols: {1} ({2:F1}% resolved)", Path.GetFileName(path), sidecar, symPct));
        sb.AppendLine(string.Format("Span    : {0:F1} s | Interval: {1} ms | Threads: {2} | Wall Samples: {3:F0}", dur, S(meta, "interval"), tStats.Count, totW));

        if (tStats.Count == 0) {
            sb.AppendLine("\n[ERROR] No DarlingLucia.exe threads matched! Processes present:");
            foreach (var kv in procs.OrderByDescending(x => x.Value).Take(20)) sb.AppendLine("  - " + kv.Key + " (" + kv.Value + " thr)");
            return sb.ToString();
        }

        sb.AppendLine("\n## 1. SUBSYSTEM BREAKDOWN (OnCPU % vs Wall %)");
        foreach (var kv in subCpu.OrderByDescending(x => x.Value)) {
            double wv; subWall.TryGetValue(kv.Key, out wv);
            sb.AppendLine(string.Format("  {0,-36} | OnCPU {1,6:F2}% | Wall {2,6:F2}%", kv.Key, 100 * kv.Value / cDen, 100 * wv / wDen));
        }

        var sThr = tStats.OrderByDescending(x => hasCpu ? x.Cpu : x.Wall).ToList();
        sb.AppendLine("\n## 2. TOP 20 THREADS (OnCPU %)");
        foreach (var ts in sThr.Take(20)) {
            var top = ts.Fns.Values.OrderByDescending(x => hasCpu ? x.CpuS : x.WallS).FirstOrDefault();
            sb.AppendLine(string.Format("  TID {0,6} | {1,-22} | OnCPU {2,6:F2}% | Wall {3,6:F2}% | {4}",
                ts.Tid, Cut(ts.Name, 22), 100 * ts.Cpu / cDen, 100 * ts.Wall / wDen, top != null ? Cut(top.Mod + "!" + top.Name, 55) : "-"));
        }

        sb.AppendLine("\n## 3. TOP 35 GLOBAL HOTSPOTS (SELF OnCPU %)");
        foreach (var f in gFns.Values.OrderByDescending(x => hasCpu ? x.CpuS : x.WallS).Take(35))
            sb.AppendLine(string.Format("  self={0,5:F2}% incl={1,5:F2}% wall={2,5:F2}% | {3,-20} | {4}",
                100 * f.CpuS / cDen, 100 * f.CpuI / cDen, 100 * f.WallS / wDen, Cut(f.Mod, 20), Cut(f.Name, 88)));

        sb.AppendLine("\n## 4. TOP 20 CALL-TREE HOTSPOTS (INCLUSIVE OnCPU %)");
        foreach (var f in gFns.Values.OrderByDescending(x => hasCpu ? x.CpuI : x.WallI).Take(20))
            sb.AppendLine(string.Format("  incl={0,5:F2}% self={1,5:F2}% | {2,-20} | {3}",
                100 * f.CpuI / cDen, 100 * f.CpuS / cDen, Cut(f.Mod, 20), Cut(f.Name, 88)));

        sb.AppendLine(string.Format("\n## 5. TOP 15 GUEST RVAs (larp-image total: {0:F2}%)", 100 * guest.Values.Sum() / cDen));
        foreach (var kv in guest.OrderByDescending(x => x.Value).Take(15))
            sb.AppendLine(string.Format("  {0,6:F2}% | {1}", 100 * kv.Value / cDen, kv.Key));

        sb.AppendLine("\n## 6. KEY THREAD DEEP-DIVE");
        var keyRx = new Regex("apu|list|dstorage|storage|dsp|xma|submit|present|render", RegexOptions.IgnoreCase);
        var pick = sThr.Take(3).Concat(sThr.Skip(3).Where(x => keyRx.IsMatch(x.Name) && (100 * x.Cpu / cDen) >= 0.3)).Take(10);
        foreach (var ts in pick) {
            double td = Math.Max(hasCpu ? ts.Cpu : ts.Wall, 1);
            sb.AppendLine(string.Format("  --- TID {0} [{1}] (OnCPU {2:F2}% | Wall {3:F2}%) ---", ts.Tid, ts.Name, 100 * ts.Cpu / cDen, 100 * ts.Wall / wDen));
            foreach (var f in ts.Fns.Values.OrderByDescending(x => hasCpu ? x.CpuS : x.WallS).Take(7))
                sb.AppendLine(string.Format("    self={0,5:F1}% (glob={1,5:F2}%) incl={2,5:F1}% | {3}!{4}",
                    100 * f.CpuS / td, 100 * f.CpuS / cDen, 100 * f.CpuI / td, Cut(f.Mod, 18), Cut(f.Name, 80)));
        }
        return sb.ToString();
    }
}
'@

if (-not ("SamplyDistillerV2" -as [type])) { Add-Type -TypeDefinition $code -Language CSharp }
$report = [SamplyDistillerV2]::Distill($ProfilePath, $TargetPid, $ProcessFilter)
[System.IO.File]::WriteAllText($OutPath, $report, [System.Text.Encoding]::UTF8)
Set-Clipboard -Value $report
Write-Host ("Done! Saved {0} KB to {1} (copied to clipboard)" -f [Math]::Round((Get-Item $OutPath).Length / 1KB, 1), $OutPath) -ForegroundColor Green