# Does what a file says, line by line, and notes when: a notice that comes up
# beside the window, a place that is red for a moment, another color of a
# window that this one covers. The notes are in <file>.log.
param([string]$order)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing @'
public class Notice : System.Windows.Forms.Form {
  protected override bool ShowWithoutActivation { get { return true; } }
  protected override System.Windows.Forms.CreateParams CreateParams {
    get { var p = base.CreateParams; p.ExStyle |= 0x08000088; return p; }
  }
}
'@
$start = [DateTime]'1970-01-01'
function Add-Note([string]$what) {
  $ms = ([DateTime]::UtcNow - $start).TotalMilliseconds.ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)
  [IO.File]::AppendAllText("$order.log", "$what $ms`n")
}
$under = New-Object Windows.Forms.Form -Property @{ Text = 'Desk behind'; ClientSize = '300,200'; StartPosition = 'Manual'; Location = '200,150'; BackColor = 'Navy' }
$win = New-Object Windows.Forms.Form -Property @{ Text = 'Desk eye'; ClientSize = '560,460'; StartPosition = 'Manual'; Location = '100,60'; BackColor = 'White' }
$cells = 0..39 | ForEach-Object {
  $p = New-Object Windows.Forms.Panel -Property @{ Size = '20,20'; Location = "$(20 + $_ % 8 * 60),$(20 + [Math]::Floor($_ / 8) * 60)"; BackColor = 'White' }
  $win.Controls.Add($p)
  $p
}
$script:done = 0
$script:notice = $null
$timer = New-Object Windows.Forms.Timer -Property @{ Interval = 15 }
$timer.Add_Tick({
  $stream = New-Object IO.FileStream $order, 'Open', 'Read', 'ReadWrite'
  $lines = (New-Object IO.StreamReader $stream).ReadToEnd().Split("`n")
  $stream.Close()
  while ($script:done -lt $lines.Length - 1) {
    $line = $lines[$script:done]
    $script:done += 1
    $what, $rest = $line.Split(' ', 2)
    if ($what -eq 'flash') {
      $n, $ms = $rest.Split(' ') | ForEach-Object { [int]$_ }
      $cells[$n].BackColor = 'Red'
      $cells[$n].Refresh()
      Add-Note "red $n $ms"
      $w = [Diagnostics.Stopwatch]::StartNew()
      while ($w.ElapsedMilliseconds -lt $ms) { [Threading.Thread]::Sleep(1) }
      $cells[$n].BackColor = 'White'
      $cells[$n].Refresh()
      Add-Note "white $n $ms"
    } elseif ($what -eq 'toast') {
      $script:notice = New-Object Notice -Property @{ FormBorderStyle = 'None'; ShowInTaskbar = $false; StartPosition = 'Manual'; Location = '700,560'; Size = '260,80'; BackColor = 'LightYellow' }
      $script:notice.Controls.Add((New-Object Windows.Forms.Label -Property @{ Text = $rest; Dock = 'Fill' }))
      $script:notice.Show()
      $script:notice.Refresh()
      Add-Note 'toast'
    } elseif ($what -eq 'gone') {
      $script:notice.Close()
    } elseif ($what -eq 'behind') {
      $under.BackColor = 'Orange'
      $under.Refresh()
      Add-Note 'behind'
    }
  }
})
$under.Show()
$win.Add_Shown({ $win.Activate(); $timer.Start() })
[void]$win.ShowDialog()
