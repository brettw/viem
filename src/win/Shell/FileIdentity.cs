using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace Viem.Windows.Shell;

internal static class FileIdentity
{
    [StructLayout(LayoutKind.Sequential)] private struct Information
    { public uint Attributes; public System.Runtime.InteropServices.ComTypes.FILETIME Created, Accessed, Written; public uint Volume, SizeHigh, SizeLow, Links, IndexHigh, IndexLow; }
    [DllImport("kernel32.dll", SetLastError = true)] private static extern bool GetFileInformationByHandle(SafeFileHandle file, out Information information);
    [StructLayout(LayoutKind.Sequential)] private struct BasicInfo
    { public long Created, Accessed, Written, Changed; public uint Attributes; }
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetFileInformationByHandleEx(SafeFileHandle file, int kind, out BasicInfo info, uint size);

    // Match the file we actually read, including replacements and edits that
    // restore the last-write time. Decline speculation without a change time.
    internal readonly record struct Version(uint Volume, uint High, uint Low, long Length, long Written, long Changed)
    {
        internal static Version? Read(SafeFileHandle file)
        {
            if (!GetFileInformationByHandle(file, out var id)
                || !GetFileInformationByHandleEx(file, 0 /* FileBasicInfo */, out var info, (uint)Marshal.SizeOf<BasicInfo>())
                || info.Changed == 0 || (id.IndexHigh == 0 && id.IndexLow == 0)) return null;
            return new(id.Volume, id.IndexHigh, id.IndexLow, ((long)id.SizeHigh << 32) | id.SizeLow, info.Written, info.Changed);
        }

        internal bool Matches(string path)
        {
            try {
                using var file = File.OpenHandle(path, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete);
                return Read(file) == this;
            } catch (Exception error) when (error is IOException or UnauthorizedAccessException) { return false; }
        }
    }
    private static (uint Volume, uint High, uint Low)? Identity(string path)
    {
        try { using var file = File.OpenHandle(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete); return GetFileInformationByHandle(file, out var i) ? (i.Volume, i.IndexHigh, i.IndexLow) : null; }
        catch { return null; }
    }
    public static bool Same(string first, string second)
    {
        if (string.Equals(Path.GetFullPath(first), Path.GetFullPath(second), StringComparison.OrdinalIgnoreCase)) return true;
        var a = Identity(first); return a != null && a == Identity(second);
    }

    internal static bool MatchesAny(string path, string[] others)
    {
        if (others.Length == 0) return false;
        if (others.Any(other => StringComparer.OrdinalIgnoreCase.Equals(Path.GetFullPath(other), path))) return true;
        var id = Identity(path);
        return id != null && others.Any(other => Identity(other) == id);
    }

    // Replacing a separate hard link leaves the original name intact. Replacing
    // another spelling of the same directory entry would overwrite the original.
    [DllImport("kernel32.dll", ExactSpelling = true)]
    private static extern unsafe uint GetFinalPathNameByHandleW(SafeFileHandle file, char* buffer, uint length, uint flags);

    internal static unsafe string FinalPath(string path)
    {
        using var file = File.OpenHandle(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        uint size = GetFinalPathNameByHandleW(file, null, 0, 0);
        if (size == 0) throw new IOException("Could not resolve the file destination.");
        var buffer = new char[size];
        fixed (char* p = buffer)
        {
            uint length = GetFinalPathNameByHandleW(file, p, size, 0);
            if (length == 0 || length >= size) throw new IOException("Could not resolve the file destination.");
            return new string(p, 0, checked((int)length));
        }
    }
}
