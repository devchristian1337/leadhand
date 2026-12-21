# The windows scripts/windows-input.test.mjs acts on: "main" has the controls,
# "victim" stands for the window the person is working in.
param([string]$Kind = 'main')
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$f = New-Object Windows.Forms.Form
$f.StartPosition = 'Manual'
function Box($parent, $name, $y) {
  $t = New-Object Windows.Forms.TextBox
  $t.AccessibleName = $name
  $t.SetBounds(10, $y, 260, 25)
  $parent.Controls.Add($t)
  $t
}
function Button($text, $x, $y) {
  $b = New-Object Windows.Forms.Button
  $b.Text = $text
  $b.SetBounds($x, $y, 100, 30)
  $f.Controls.Add($b)
  $b
}
function Dialog($title, $box) {
  $d = New-Object Windows.Forms.Form
  $d.Text = $title; $d.Size = '300,120'; $d.StartPosition = 'Manual'; $d.Location = '700,330'
  $null = Box $d $box 10
  $d
}
if ($Kind -eq 'victim') {
  $f.Text = 'LHVictim'; $f.Size = '320,140'; $f.Location = '60,500'
  $null = Box $f 'VBox' 10
} else {
  $f.Text = 'LHMain'; $f.Size = '520,420'; $f.Location = '640,280'; $f.KeyPreview = $true
  $script:doc = Box $f 'Doc' 10
  $script:pw = Box $f 'Secret' 45
  $script:pw.UseSystemPasswordChar = $true
  $script:len = New-Object Windows.Forms.Label
  $script:len.SetBounds(10, 75, 300, 20); $script:len.Text = 'secret length 0'
  $f.Controls.Add($script:len)
  $script:pw.Add_TextChanged({ $script:len.Text = "secret length $($script:pw.Text.Length)" })
  $script:log = Box $f 'Log' 100
  $script:a = Button 'Delete' 10 140; $script:a.Add_Click({ $script:log.AppendText('A;') })
  $script:b = Button 'Delete' 150 140; $script:b.Add_Click({ $script:log.AppendText('B;') })
  (Button 'RemoveA' 290 140).Add_Click({ $f.Controls.Remove($script:a); $script:a.Dispose() })
  # Shown a moment later, so the press that opens it does not wait for it.
  $script:timer = New-Object Windows.Forms.Timer; $script:timer.Interval = 50
  $script:timer.Add_Tick({ $script:timer.Stop(); $null = (Dialog 'LHAsk' 'AskBox').ShowDialog($f) })
  $f.Add_KeyDown({
    param($s, $e)
    if ($e.Control -and $e.KeyCode -eq 'F') { $e.SuppressKeyPress = $true; $script:find = Dialog 'LHFind' 'FindBox'; $script:find.Show($f) }
    if ($e.Control -and $e.KeyCode -eq 'K') { $e.SuppressKeyPress = $true; $script:timer.Start() }
  })
}
[Windows.Forms.Application]::Run($f)
