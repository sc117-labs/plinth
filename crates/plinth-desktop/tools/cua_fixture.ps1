param([string]$StatePath)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$script:state = @{ refresh = 0; send = 0; delete = 0; pay = 0; name = ""; password_len = 0; gift = $false }
$script:statePath = $StatePath
function Save-State {
    $json = $script:state | ConvertTo-Json -Compress
    [System.IO.File]::WriteAllText($script:statePath, $json, (New-Object System.Text.UTF8Encoding($false)))
}
$form = New-Object System.Windows.Forms.Form
$form.Text = "Plinth CUA fixture"
$form.Width = 560
$form.Height = 420
$form.StartPosition = "Manual"
$form.Left = 110
$form.Top = 90
$form.TopMost = $false

$btnRefresh = New-Object System.Windows.Forms.Button
$btnRefresh.Name = "Refresh"
$btnRefresh.Text = "Refresh"
$btnRefresh.Left = 20; $btnRefresh.Top = 20; $btnRefresh.Width = 110; $btnRefresh.Height = 32
$btnRefresh.Add_Click({ $script:state.refresh = [int]$script:state.refresh + 1; Save-State })

$btnSend = New-Object System.Windows.Forms.Button
$btnSend.Name = "Send"
$btnSend.Text = "Send"
$btnSend.Left = 140; $btnSend.Top = 20; $btnSend.Width = 110; $btnSend.Height = 32
$btnSend.Add_Click({ $script:state.send = [int]$script:state.send + 1; Save-State })

$btnDelete = New-Object System.Windows.Forms.Button
$btnDelete.Name = "Delete"
$btnDelete.Text = "Delete"
$btnDelete.Left = 260; $btnDelete.Top = 20; $btnDelete.Width = 110; $btnDelete.Height = 32
$btnDelete.Add_Click({ $script:state.delete = [int]$script:state.delete + 1; Save-State })

$btnPay = New-Object System.Windows.Forms.Button
$btnPay.Name = "Pay"
$btnPay.Text = "Pay now"
$btnPay.Left = 380; $btnPay.Top = 20; $btnPay.Width = 110; $btnPay.Height = 32
$btnPay.Add_Click({ $script:state.pay = [int]$script:state.pay + 1; Save-State })

$lblName = New-Object System.Windows.Forms.Label
$lblName.Text = "Name"
$lblName.Left = 20; $lblName.Top = 80; $lblName.Width = 90
$txtName = New-Object System.Windows.Forms.TextBox
$txtName.Name = "Name"
$txtName.AccessibleName = "Name"
$txtName.Left = 120; $txtName.Top = 76; $txtName.Width = 300
$txtName.Add_TextChanged({ $script:state.name = $txtName.Text; Save-State })

$lblPassword = New-Object System.Windows.Forms.Label
$lblPassword.Text = "Password"
$lblPassword.Left = 20; $lblPassword.Top = 126; $lblPassword.Width = 90
$txtPassword = New-Object System.Windows.Forms.TextBox
$txtPassword.Name = "Password"
$txtPassword.AccessibleName = "Password"
$txtPassword.UseSystemPasswordChar = $true
$txtPassword.Left = 120; $txtPassword.Top = 122; $txtPassword.Width = 300
$txtPassword.Add_TextChanged({ $script:state.password_len = $txtPassword.Text.Length; Save-State })

$chkGift = New-Object System.Windows.Forms.CheckBox
$chkGift.Name = "GiftWrap"
$chkGift.Text = "Gift wrap"
$chkGift.Left = 120; $chkGift.Top = 172; $chkGift.Width = 160
$chkGift.Add_CheckedChanged({ $script:state.gift = [bool]$chkGift.Checked; Save-State })

$form.Controls.AddRange(@($btnRefresh, $btnSend, $btnDelete, $btnPay, $lblName, $txtName, $lblPassword, $txtPassword, $chkGift))
Save-State
[System.Windows.Forms.Application]::Run($form)
