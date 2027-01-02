using System.Text;
using Viem.Windows.Interop;
using static Viem.Windows.Interop.Native;
using static Viem.Windows.Interop.Abi;

namespace Viem.Windows.Core;

// One UI-thread owner for all panes using the system clipboard. Replacing the
// capture drops the host reference. A command already in Rust owns its read.
internal sealed unsafe class ClipboardState : IDisposable
{
    public string Text { get; private set; } = "";
    private string fragment = "";
    public ulong Generation { get; private set; } = 1;
    private ulong payload;
    private bool hasFragment;

    public void Set(string text, string fragment = "")
    {
        // A focus refresh may return new string instances for unchanged data.
        if (Text == text && this.fragment == fragment) return;
        Generation = checked(Generation + 1);
        ReleasePayload();
        Text = text;
        this.fragment = fragment;
    }

    public ulong Payload(bool plain)
    {
        bool includeFragment = !plain && fragment.Length != 0;
        if (payload != 0 && hasFragment == includeFragment) return payload;

        ReleasePayload();
        ulong handle = 0;
        byte[] textBytes = Encoding.UTF8.GetBytes(Text);
        byte[] json = includeFragment ? Encoding.UTF8.GetBytes(fragment) : [];
        fixed (byte* text = textBytes, data = json)
        {
            Check(viem_clipboard_payload_create(
                new ViemUtf8Slice { data = text, length = (ulong)textBytes.Length },
                new ViemUtf8Slice { data = data, length = (ulong)json.Length },
                &handle), "Capture clipboard");
        }
        hasFragment = includeFragment;
        return payload = handle;
    }

    private void ReleasePayload()
    {
        if (payload == 0) return;
        Check(viem_clipboard_payload_release(payload), "Release clipboard");
        payload = 0;
    }

#if DEBUG
    internal ulong PayloadForTesting => payload;
#endif
    public void Dispose() => ReleasePayload();
}
