using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Automation;
using System.Windows.Forms;

namespace LyraTray
{
    internal static class BrowserTab
    {
        public static IntPtr SelectExisting(string title)
        {
            var browserClasses = new OrCondition(
                new PropertyCondition(AutomationElement.ClassNameProperty, "Chrome_WidgetWin_1"),
                new PropertyCondition(AutomationElement.ClassNameProperty, "MozillaWindowClass"));
            var lyraTabs = new AndCondition(
                new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.TabItem),
                new PropertyCondition(AutomationElement.NameProperty, title));

            try
            {
                foreach (AutomationElement browser in AutomationElement.RootElement.FindAll(TreeScope.Children, browserClasses))
                {
                    IntPtr window = SelectInWindow(browser, lyraTabs, title);
                    if (window != IntPtr.Zero) return window;
                }
            }
            catch (COMException) { }
            catch (ElementNotAvailableException) { }
            return IntPtr.Zero;
        }

        private static IntPtr SelectInWindow(AutomationElement browser, Condition lyraTabs, string expectedTitle)
        {
            try
            {
                var window = new IntPtr(browser.Current.NativeWindowHandle);
                if (window == IntPtr.Zero) return window;
                foreach (AutomationElement tab in browser.FindAll(TreeScope.Descendants, lyraTabs))
                {
                    object pattern;
                    if (tab.TryGetCurrentPattern(SelectionItemPattern.Pattern, out pattern))
                    {
                        ((SelectionItemPattern)pattern).Select();
                        return window;
                    }
                    if (tab.TryGetCurrentPattern(InvokePattern.Pattern, out pattern))
                    {
                        ((InvokePattern)pattern).Invoke();
                        return window;
                    }
                }
                // A browser without an accessible tab strip may still have Lyra selected.
                string title = browser.Current.Name;
                if (HasTitle(title, expectedTitle)) return window;
            }
            catch (COMException) { }
            catch (ElementNotAvailableException) { }
            catch (InvalidOperationException) { }
            return IntPtr.Zero;
        }

        public static void Activate(IntPtr window)
        {
            if (IsIconic(window)) ShowWindowAsync(window, 9); // SW_RESTORE
            if (!SetForegroundWindow(window)) FlashWindow(window, true);
        }

        private static bool HasTitle(string windowTitle, string tabTitle)
        {
            return windowTitle == tabTitle ||
                windowTitle.StartsWith(tabTitle + " - ", StringComparison.Ordinal) ||
                windowTitle.StartsWith(tabTitle + " \u2014 ", StringComparison.Ordinal);
        }

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetWindowText(IntPtr window, StringBuilder title, int capacity);

        [DllImport("user32.dll")]
        private static extern bool IsIconic(IntPtr window);

        [DllImport("user32.dll")]
        private static extern bool ShowWindowAsync(IntPtr window, int command);

        [DllImport("user32.dll")]
        private static extern bool SetForegroundWindow(IntPtr window);

        [DllImport("user32.dll")]
        private static extern bool FlashWindow(IntPtr window, bool invert);
    }
}
