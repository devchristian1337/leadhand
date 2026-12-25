# An isolated window for bench-read.mjs. Only report the handle once visible.
param([int]$Rows, [int]$Columns)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$form = New-Object Windows.Forms.Form
$form.Text = 'Seat map'
$form.StartPosition = 'CenterScreen'
$form.ClientSize = [Drawing.Size]::new(56 * $Columns + 16, 40 * $Rows + 16)
$form.FormBorderStyle = 'FixedDialog'
for ($row = 0; $row -lt $Rows; $row++) {
    for ($column = 0; $column -lt $Columns; $column++) {
        $button = New-Object Windows.Forms.Button
        $button.Text = '{0}{1:00}' -f [char](65 + $row), ($column + 1)
        $button.SetBounds(8 + 56 * $column, 8 + 40 * $row, 52, 36)
        $form.Controls.Add($button)
    }
}
$form.Add_Shown({ [Console]::WriteLine($form.Handle.ToInt64()) })
[Windows.Forms.Application]::Run($form)
