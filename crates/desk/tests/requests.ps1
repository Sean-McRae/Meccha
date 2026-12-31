# Requests that come in on top, one every 700 ms, each with a field and a
# button called like all the others. "kept": every row has controls of its
# own that move down. "reused": the controls stay where they are, and the
# next request gets them. What was really done is written to a file.
# "wild": not in a beat, but after 200 to 1500 ms, and no more than 14 rows; it
# can be paused. "quick": the same after 70 to 150 ms. "crowd": "kept" with
# ninety rows, which take long to read. "still": no new rows, only a clock and
# a progress bar go on. Which row is on top is written to the file too.
param([string]$kind, [string]$out, [string]$beat)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$win = New-Object Windows.Forms.Form -Property @{ Text = 'Desk requests'; ClientSize = '460,600'; StartPosition = 'Manual'; Location = '160,60' }
$many, $most, $script:next = if ($kind -eq 'crowd') { 90, 90, 140 } else { 10, 14, 40 }
$wild = $beat -ne 'steady'
$script:own = $false
$script:all = New-Object Collections.ArrayList
$rows = New-Object Collections.ArrayList
($script:next - 1)..($script:next - $many) | ForEach-Object { [void]$script:all.Add(@{ N = $_; Note = '' }) }

function New-Row($request, $y) {
  $pane = New-Object Windows.Forms.Panel -Property @{ Location = "0,$y"; Size = '460,28' }
  $words = New-Object Windows.Forms.Label -Property @{ Text = "Request $($request.N)"; Location = '16,6'; Width = 100 }
  $note = New-Object Windows.Forms.TextBox -Property @{ AccessibleName = 'Note'; Location = '130,3'; Width = 150; Tag = $request }
  $yes = New-Object Windows.Forms.Button -Property @{ Text = 'Accept'; Location = '300,1'; Width = 90; Height = 26; Tag = $request }
  $note.Add_TextChanged({ if (-not $script:own) { $this.Tag.Note = $this.Text; [IO.File]::AppendAllText($out, "note $($this.Tag.N)`n") } })
  $yes.Add_Click({ [IO.File]::AppendAllText($out, "accept $($this.Tag.N)`n") })
  $pane.Controls.AddRange(@($words, $note, $yes))
  @{ Pane = $pane; Words = $words; Note = $note; Yes = $yes }
}

$y = 0
foreach ($request in $script:all) {
  $row = New-Row $request $y
  [void]$rows.Add($row)
  $win.Controls.Add($row.Pane)
  $y += 30
}
$chance = New-Object Random 7
$timer = New-Object Windows.Forms.Timer -Property @{ Interval = 700 }
$timer.Add_Tick({
  $request = @{ N = $script:next; Note = '' }
  $script:next += 1
  if ($beat -eq 'quick') { $timer.Interval = $chance.Next(70, 150) } elseif ($wild) { $timer.Interval = $chance.Next(200, 1500) }
  # From here until the new one on top is told it is neither the old nor the new.
  [IO.File]::AppendAllText($out, "goes`n")
  $win.SuspendLayout()
  if ($kind -ne 'reused') {
    foreach ($row in $rows) { $row.Pane.Top += 30 }
    $row = New-Row $request 0
    [void]$rows.Insert(0, $row)
    $win.Controls.Add($row.Pane)
    $win.Controls.SetChildIndex($row.Pane, 0)
    if ($wild -and $rows.Count -gt $most) {
      $last = $rows[$rows.Count - 1]
      $rows.RemoveAt($rows.Count - 1)
      $win.Controls.Remove($last.Pane)
      $last.Pane.Dispose()
    }
  } else {
    $script:all.Insert(0, $request)
    $script:own = $true
    for ($i = 0; $i -lt $rows.Count; $i++) {
      $rows[$i].Words.Text = "Request $($script:all[$i].N)"
      $rows[$i].Note.Tag = $rows[$i].Yes.Tag = $script:all[$i]
      $rows[$i].Note.Text = $script:all[$i].Note
    }
    $script:own = $false
  }
  $win.ResumeLayout()
  [IO.File]::AppendAllText($out, "top $($request.N)`n")
})
[IO.File]::AppendAllText($out, "top $($script:next - 1)`n")
if ($kind -eq 'still') {
  $clock = New-Object Windows.Forms.Label -Property @{ Text = '0.0 s'; Location = '16,500'; Width = 100 }
  $bar = New-Object Windows.Forms.ProgressBar -Property @{ Location = '130,500'; Width = 260 }
  $win.Controls.AddRange(@($clock, $bar))
  $script:at = 0
  $going = New-Object Windows.Forms.Timer -Property @{ Interval = 100 }
  $going.Add_Tick({
    $script:at += 1
    $clock.Text = "$([math]::Floor($script:at / 10)).$($script:at % 10) s"
    $bar.Value = $script:at % 100
  })
  $going.Start()
} else {
  if ($wild) {
    $pause = New-Object Windows.Forms.CheckBox -Property @{ Text = 'Pause'; Location = '16,560'; Width = 100 }
    $pause.Add_CheckedChanged({ $timer.Enabled = -not $pause.Checked })
    $win.Controls.Add($pause)
  }
  $timer.Start()
}
[void]$win.ShowDialog()
