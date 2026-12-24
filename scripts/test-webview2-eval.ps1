param(
    [Parameter(Mandatory=$true)][string]$Cases,
    [Parameter(Mandatory=$true)][string]$Output,
    [Parameter(Mandatory=$true)][string]$Profile,
    [string]$Package = 'E:\CodexBuild\64gram-checkin-release\packages\Microsoft.Web.WebView2'
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Web.Extensions
$core = Join-Path $Package 'lib\net45\Microsoft.Web.WebView2.Core.dll'
$forms = Join-Path $Package 'lib\net45\Microsoft.Web.WebView2.WinForms.dll'
Add-Type -Path $core
Add-Type -Path $forms
Add-Type -ReferencedAssemblies @('System.Windows.Forms', 'System.Drawing', 'System.Web.Extensions', $core, $forms) -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

public static class WebviewEvalRunner {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)]
    public static extern bool SetDllDirectory(string path);
    public static void Run(string casesFile, string output, string profile) {
        var serializer = new JavaScriptSerializer();
        serializer.MaxJsonLength = 4 * 1024 * 1024;
        var cases = serializer.DeserializeObject(File.ReadAllText(casesFile)) as object[];
        File.WriteAllText(output, "");
        var form = new Form { Width = 600, Height = 400, Text = "Isolated WebView2 eval test" };
        var view = new WebView2 { Dock = DockStyle.Fill };
        form.Controls.Add(view);
        var index = 0;
        var timer = new Timer { Interval = 20000 };
        Exception failure = null;
        timer.Tick += (s, e) => { failure = new Exception("WebView2 test timed out at case " + index); form.Close(); };
        form.Shown += async (s, e) => {
            try {
                var environment = await CoreWebView2Environment.CreateAsync(null, profile);
                await view.EnsureCoreWebView2Async(environment);
                view.CoreWebView2.WebMessageReceived += (sender, message) => {
                    try {
                        File.AppendAllText(output, message.TryGetWebMessageAsString() + Environment.NewLine);
                        index++;
                        if (index == cases.Length) { form.Close(); return; }
                        var next = (Dictionary<string, object>)cases[index];
                        view.CoreWebView2.ExecuteScriptAsync((string)next["code"]);
                    } catch (Exception error) { failure = error; form.Close(); }
                };
                view.CoreWebView2.NavigationCompleted += async (sender, navigation) => {
                    if (!navigation.IsSuccess) { failure = new Exception("Fixture navigation failed"); form.Close(); return; }
                    await view.CoreWebView2.ExecuteScriptAsync("window.external = {invoke: s => window.chrome.webview.postMessage(s)};");
                    var first = (Dictionary<string, object>)cases[0];
                    await view.CoreWebView2.ExecuteScriptAsync((string)first["code"]);
                };
                view.NavigateToString("<!doctype html><title>Eval fixture</title><button>Fixture button</button>");
                timer.Start();
            } catch (Exception error) { failure = error; form.Close(); }
        };
        Application.Run(form);
        timer.Stop();
        timer.Dispose();
        view.Dispose();
        form.Dispose();
        if (failure != null) throw failure;
        if (index != cases.Length) throw new Exception("Not all eval cases ran");
    }
}
'@
if (-not [WebviewEvalRunner]::SetDllDirectory((Join-Path $Package 'runtimes\win-x64\native'))) { throw 'Cannot set WebView2 loader directory' }
[WebviewEvalRunner]::Run($Cases, $Output, $Profile)
Write-Host 'WebView2 eval fixture completed'
