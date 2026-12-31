# A button that comes, stays a while and goes, each time a new one.
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$win = New-Object Windows.Forms.Form -Property @{ Text = 'Desk young'; ClientSize = '460,300'; StartPosition = 'Manual'; Location = '160,60'; BackColor = 'White' }
$script:n = 0
$script:button = $null
$chance = New-Object Random 7
$timer = New-Object Windows.Forms.Timer -Property @{ Interval = 1000 }
$timer.Add_Tick({
  if ($script:button) {
    $win.Controls.Remove($script:button)
    $script:button.Dispose()
    $script:button = $null
    $timer.Interval = $chance.Next(700, 1000)
  } else {
    $script:n += 1
    $script:button = New-Object Windows.Forms.Button -Property @{ Text = "Young $($script:n)"; Location = '60,80'; Size = '220,90'; FlatStyle = 'Flat'; BackColor = 'Black'; ForeColor = 'DimGray' }
    $win.Controls.Add($script:button)
    $timer.Interval = $chance.Next(900, 1300)
  }
})
$timer.Start()
[void]$win.ShowDialog()
