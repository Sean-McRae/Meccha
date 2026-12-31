# The form in WPF's controls, which draw themselves in one window.
Add-Type -AssemblyName PresentationFramework
$win = [Windows.Markup.XamlReader]::Parse(@'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        Title="Desk form" Width="640" Height="600" Left="120" Top="90" WindowStartupLocation="Manual">
  <Canvas>
    <Label Canvas.Left="16" Canvas.Top="12" Target="{Binding ElementName=who}">Name:</Label>
    <TextBox x:Name="who" AutomationProperties.Name="Name" Canvas.Left="90" Canvas.Top="14" Width="220" Height="24"/>
    <Button x:Name="greet" Canvas.Left="330" Canvas.Top="12" Width="100" Height="28">Greet</Button>
    <CheckBox x:Name="loud" Canvas.Left="20" Canvas.Top="54">Loud</CheckBox>
    <ComboBox x:Name="color" AutomationProperties.Name="Color" Canvas.Left="90" Canvas.Top="86" Width="140">
      <ComboBoxItem>Red</ComboBoxItem><ComboBoxItem>Green</ComboBoxItem><ComboBoxItem>Blue</ComboBoxItem>
    </ComboBox>
    <ListBox x:Name="fruits" AutomationProperties.Name="Fruits" Canvas.Left="20" Canvas.Top="130" Width="200" Height="120"/>
    <TextBlock x:Name="said" Canvas.Left="20" Canvas.Top="270">Nothing yet</TextBlock>
    <Border x:Name="board" Canvas.Left="240" Canvas.Bottom="40" Width="340" Height="100" Background="White" BorderBrush="Gray" BorderThickness="1"/>
  </Canvas>
</Window>
'@)
$el = @{}
'who', 'greet', 'loud', 'color', 'fruits', 'said', 'board' | ForEach-Object { $el[$_] = $win.FindName($_) }
1..40 | ForEach-Object { [void]$el.fruits.Items.Add("Fruit $_") }
$el.greet.Add_Click({ $el.said.Text = "Hello " + $el.who.Text })
$el.loud.Add_Checked({ $el.said.Text = "Loud on" })
$el.color.Add_SelectionChanged({ $el.said.Text = "Color " + $el.color.SelectedItem.Content })
$el.fruits.Add_SelectionChanged({ $el.said.Text = "Took " + $el.fruits.SelectedItem })
$script:from = $null
$el.board.Add_MouseLeftButtonDown({ param($s, $e) $script:from = $e.GetPosition($el.board); [void]$el.board.CaptureMouse() })
$el.board.Add_MouseLeftButtonUp({ param($s, $e)
  if ($script:from) {
    $to = $e.GetPosition($el.board)
    $el.said.Text = "Drew {0:0} across and {1:0} down" -f ($to.X - $script:from.X), ($to.Y - $script:from.Y)
    $script:from = $null
    $el.board.ReleaseMouseCapture()
  }
})
[void]$win.ShowDialog()
