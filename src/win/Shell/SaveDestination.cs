using System.Security.Cryptography;

namespace Viem.Windows.Shell;

// Workers only receive the paths and bytes captured by the UI thread.
internal sealed record SaveDestination(string Path, string Target, string? Original)
{
    internal bool Current => Original == Path;

    internal static SaveDestination Resolve(string? original, string path, string[] others)
    {
        CheckAliases(original, path, others);
        return new(path, ResolveTarget(path), original);
    }

    internal static void CheckOtherOpenDocuments(string[] others, string path)
    {
        if (FileIdentity.MatchesAny(path, others))
            throw new IOException("That file is already open in another document.");
    }

    private static void CheckAliases(string? original, string path, string[] others)
    {
        CheckOtherOpenDocuments(others, path);
        if (original != null && original != path && FileIdentity.Same(original, path) &&
            (StringComparer.OrdinalIgnoreCase.Equals(original, path) ||
             StringComparer.OrdinalIgnoreCase.Equals(FileIdentity.FinalPath(original), FileIdentity.FinalPath(path))))
            throw new IOException("The destination is an alias of the original file.");
    }

    // Preserve a symbolic link at the bound name when replacing its target.
    private static string ResolveTarget(string path) =>
        File.Exists(path) ? File.ResolveLinkTarget(path, true)?.FullName ?? path : path;

    internal bool TryWrite(byte[] bytes, SaveObservation expected, string[] others) =>
        Preferences.TryAtomicWrite(Target, bytes, () => CanCommit(expected, others));

    internal bool CanCommit(SaveObservation expected, string[] others)
    {
        CheckAliases(Original, Path, others);
        bool unchanged = expected.StillCurrent(Target);
        // Re-resolve the requested name after flushing the temporary file.
        // Checking the old target alone misses a retargeted link.
        if (ResolveTarget(Path) != Target)
            throw new IOException("The save destination changed while saving.");
        return unchanged;
    }
}

// A saved baseline requires a content comparison. For other destinations a
// reliable file version is sufficient to detect changes during the save.
internal sealed record SaveObservation(FileIdentity.Version? Version, byte[]? Digest)
{
    internal bool Missing => Version == null && Digest == null;

    internal static SaveObservation Read(string path, bool requireDigest)
    {
        try
        {
            using var input = new FileStream(path, FileMode.Open, FileAccess.Read,
                FileShare.ReadWrite | FileShare.Delete, 65536, FileOptions.SequentialScan);
            var version = FileIdentity.Version.Read(input.SafeFileHandle);
            return new(version, requireDigest || version == null ? SHA256.HashData(input) : null);
        }
        catch (Exception error) when (error is FileNotFoundException or DirectoryNotFoundException)
        {
            return new(null, null);
        }
    }

    internal bool StillCurrent(string path)
    {
        var current = Read(path, requireDigest: !Missing && Version == null);
        if (Missing || current.Missing) return Missing == current.Missing;
        if (Version == null) return Digest!.AsSpan().SequenceEqual(current.Digest);
        if (current.Version == null) throw new IOException("The destination version could not be checked.");
        return Version == current.Version;
    }
}
