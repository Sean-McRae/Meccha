// The form in WinUI's controls, as the newer programs of Windows have them.
using System.Linq;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace DeskForm;

public partial class App : Application {
    Window win;

    public App() { InitializeComponent(); }

    protected override void OnLaunched(LaunchActivatedEventArgs args) {
        var on = new Canvas();
        T Put<T>(T e, double x, double y, double w, double h, string name = null) where T : FrameworkElement {
            Canvas.SetLeft(e, x); Canvas.SetTop(e, y); e.Width = w; e.Height = h;
            if (name != null) AutomationProperties.SetName(e, name);
            on.Children.Add(e);
            return e;
        }
        var said = new TextBlock { Text = "Nothing yet" };
        Put(new TextBlock { Text = "Name:" }, 20, 20, 60, 24);
        var who = Put(new TextBox(), 90, 14, 220, 32, "Name");
        Put(new Button { Content = "Greet" }, 330, 14, 100, 32).Click += (s, e) => said.Text = "Hello " + who.Text;
        var loud = Put(new CheckBox { Content = "Loud" }, 20, 54, 120, 32);
        loud.Checked += (s, e) => said.Text = "Loud on";
        var color = Put(new ComboBox(), 90, 90, 140, 32, "Color");
        foreach (var c in new[] { "Red", "Green", "Blue" }) color.Items.Add(c);
        color.SelectedIndex = 0;
        color.SelectionChanged += (s, e) => said.Text = "Color " + color.SelectedItem;
        var fruits = Put(new ListView(), 20, 130, 200, 130, "Fruits");
        foreach (var i in Enumerable.Range(1, 40)) fruits.Items.Add("Fruit " + i);
        fruits.SelectionChanged += (s, e) => said.Text = "Took " + fruits.SelectedItem;
        Put(said, 20, 280, 400, 24);
        var board = Put(new Border { Background = new SolidColorBrush(Microsoft.UI.Colors.White) }, 240, 420, 340, 100);
        Windows.Foundation.Point from = default;
        board.PointerPressed += (s, e) => { from = e.GetCurrentPoint(board).Position; board.CapturePointer(e.Pointer); };
        board.PointerReleased += (s, e) => { var to = e.GetCurrentPoint(board).Position; said.Text = $"Drew {to.X - from.X:0} across and {to.Y - from.Y:0} down"; };
        win = new Window { Title = "Desk form", Content = on };
        win.AppWindow.MoveAndResize(new Windows.Graphics.RectInt32(120, 90, 640, 600));
        win.Activate();
    }
}
