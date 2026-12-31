# A window with very many controls: rows of a text, a field and a button, far
# more than can be seen. `beat`: so many milliseconds until one more comes in
# on top, for ever; 0: none comes. "wpf": the same made of WPF's controls. The
# title says which row is on top and how many can be seen whole: what the
# window itself knows of it.
param([string]$kind, [int]$many, [int]$beat)
if ($kind -eq 'wpf') {
  Add-Type -AssemblyName PresentationFramework, PresentationCore, WindowsBase
  $win = New-Object Windows.Window -Property @{ Title = 'Desk many'; Width = 480; Height = 640; Left = 160; Top = 60; WindowStartupLocation = 'Manual' }
  $all = New-Object Windows.Controls.StackPanel
  function New-Row($n) {
    $row = New-Object Windows.Controls.StackPanel -Property @{ Orientation = 'Horizontal'; Height = 30 }
    $note = New-Object Windows.Controls.TextBox -Property @{ Width = 150 }
    [Windows.Automation.AutomationProperties]::SetName($note, 'Note')
    [void]$row.Children.Add((New-Object Windows.Controls.TextBlock -Property @{ Text = "Request $n"; Width = 110 }))
    [void]$row.Children.Add($note)
    $yes = New-Object Windows.Controls.Button -Property @{ Content = 'Accept'; Width = 90; Tag = $n }
    $yes.Add_Click({ $win.Title = "Desk many: accepted $($this.Tag)" })
    [void]$row.Children.Add($yes)
    $row
  }
  for ($n = $many; $n -ge 1; $n--) { [void]$all.Children.Add((New-Row $n)) }
  $pane = New-Object Windows.Controls.ScrollViewer -Property @{ Content = $all }
  $win.Content = $pane
  function Show-Truth { $win.Title = "Desk many $script:many $([Math]::Floor($pane.ViewportHeight / 30))" }
  $win.Add_ContentRendered({ Show-Truth })
  if ($beat) {
    $timer = New-Object Windows.Threading.DispatcherTimer -Property @{ Interval = [TimeSpan]::FromMilliseconds($beat) }
    $timer.Add_Tick({ $script:many += 1; $all.Children.Insert(0, (New-Row $script:many)); Show-Truth })
    $timer.Start()
  }
  [void]$win.ShowDialog()
  return
}
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$win = New-Object Windows.Forms.Form -Property @{ Text = 'Desk many'; ClientSize = '460,600'; StartPosition = 'Manual'; Location = '160,60' }
$rows = New-Object Collections.ArrayList
function New-Row($n, $y) {
  $pane = New-Object Windows.Forms.Panel -Property @{ Location = "0,$y"; Size = '440,28' }
  $words = New-Object Windows.Forms.Label -Property @{ Text = "Request $n"; Location = '16,6'; Width = 100 }
  $note = New-Object Windows.Forms.TextBox -Property @{ AccessibleName = 'Note'; Location = '130,3'; Width = 150 }
  $yes = New-Object Windows.Forms.Button -Property @{ Text = 'Accept'; Location = '300,1'; Width = 90; Height = 26; Tag = $n }
  $yes.Add_Click({ $win.Text = "Desk many: accepted $($this.Tag)" })
  $pane.Controls.AddRange(@($words, $note, $yes))
  $pane
}
$win.SuspendLayout()
for ($n = $many; $n -ge 1; $n--) { [void]$rows.Add((New-Row $n (30 * ($many - $n)))) }
$win.Controls.AddRange($rows.ToArray([Windows.Forms.Control]))
$win.ResumeLayout()
function Show-Truth {
  $seen = 0
  while ($seen -lt $rows.Count -and $rows[$seen].Bottom -le $win.ClientSize.Height) { $seen++ }
  $win.Text = "Desk many $script:many $seen"
}
$win.Add_Shown({ Show-Truth })
if ($beat) {
  $timer = New-Object Windows.Forms.Timer -Property @{ Interval = $beat }
  $timer.Add_Tick({
    $script:many += 1
    $win.SuspendLayout()
    foreach ($row in $rows) { $row.Top += 30 }
    $row = New-Row $script:many 0
    [void]$rows.Insert(0, $row)
    $win.Controls.Add($row)
    $win.Controls.SetChildIndex($row, 0)
    $win.ResumeLayout()
    Show-Truth
  })
  $timer.Start()
}
[void]$win.ShowDialog()
