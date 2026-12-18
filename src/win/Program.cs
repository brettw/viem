using System.Diagnostics.CodeAnalysis;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Viem.Windows.Diagnostics;
using Viem.Windows.Shell;

namespace Viem.Windows;

// Keep the generated WinUI entry point's initialization order, with trace
// boundaries before Application construction (including its field initializers).
internal static class Program
{
    // AppWindow returns a base presenter. C#/WinRT discovers its native subtype
    // by runtime class name; retain this projection and its RCW factory metadata.
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Microsoft.UI.Windowing.OverlappedPresenter))]
    [STAThread]
    private static void Main(string[] args)
    {
        StartupPerformance.Mark("process.main");
        OpenInvocation request;
        try { request = OpenInvocation.FromCommandLine(args, Environment.CurrentDirectory); }
        catch (Exception error) { App.ShowLaunchError(error); return; }

        // Elect the primary on the thread that owns the mutex. Its worker
        // can start projecting the first file before WinUI calls OnLaunched.
        string profile = Preferences.DefaultDirectory;
        InstanceBroker broker;
        using (StartupPerformance.Measure("instance.broker")) broker = new InstanceBroker(profile);
        using var lifetime = broker;
        var preparation = Task.Run(() => {
            var preferences = new Preferences(profile);
            var launch = broker.IsPrimary ? new EditorWindow.LaunchPreparation(request, preferences) : null;
            if (launch != null) preferences.PrepareLaunchTheme();
            return (preferences, launch);
        });
        using (StartupPerformance.Measure("runtime.comWrappers")) WinRT.ComWrappersSupport.InitializeComWrappers();
        // These agile font indices need COM projections but no XAML controls.
        // Start them before Application.Start so native font discovery overlaps
        // framework initialization as well as construction of the first window.
        Rendering.FontCatalog.PrepareFonts();
        StartupPerformance.Mark("application.start");
        Application.Start(parameters => {
            StartupPerformance.Mark("application.callback");
            SynchronizationContext.SetSynchronizationContext(new DispatcherQueueSynchronizationContext(DispatcherQueue.GetForCurrentThread()));
            (Preferences preferences, EditorWindow.LaunchPreparation? launch) initial;
            using (StartupPerformance.Measure("preferences.join")) initial = preparation.GetAwaiter().GetResult();
            using (StartupPerformance.Measure("application.construct"))
                _ = new App(initial.preferences, broker, request, initial.launch);
        });
    }
}
