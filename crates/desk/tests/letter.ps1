# A letter that can be sent or thrown away: what a press does is told from the
# words on it, and "Other" gives "Next" another meaning.
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$win = New-Object Windows.Forms.Form -Property @{ Text = 'Desk letter'; ClientSize = '460,220'; StartPosition = 'Manual'; Location = '160,120' }
$words = New-Object Windows.Forms.TextBox -Property @{ AccessibleName = 'Message'; Location = '20,20'; Width = 420 }
$said = New-Object Windows.Forms.Label -Property @{ Text = 'Nothing yet'; Location = '20,130'; AutoSize = $true }
$win.Controls.Add($words)
$b = @{}
$x = 20
foreach ($name in 'Send', 'Delete all', 'Next', 'Other') {
  $b[$name] = New-Object Windows.Forms.Button -Property @{ Text = $name; Location = "$x,60"; Width = 95; Height = 30 }
  $win.Controls.Add($b[$name])
  $x += 105
}
$win.Controls.Add($said)
$b['Send'].Add_Click({ $said.Text = 'Sent ' + $words.Text })
$b['Delete all'].Add_Click({ $said.Text = 'Deleted all' })
$b['Next'].Add_Click({ $said.Text = 'Went ' + $b['Next'].Text })
$b['Other'].Add_Click({ $b['Next'].Text = if ($b['Next'].Text -eq 'Next') { 'Delete this' } else { 'Next' } })
$win.AcceptButton = $b['Send']
[void]$win.ShowDialog()
