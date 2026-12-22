<?php
require 'vendor/autoload.php';
$app = require 'bootstrap/app.php';
$app->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap();

use App\Models\User;
use Illuminate\Support\Facades\Artisan;
use Illuminate\Support\Facades\DB;

if (!DB::table('oauth_clients')->where('revoked', false)->where('name', 'plamenu')->exists()) {
    Artisan::call('passport:client', ['--personal' => true, '--name' => 'plamenu', '--no-interaction' => true]);
}
// Passport rejects tokens whose user and client IDs coincide on this schema.
if (!User::exists()) {
    Artisan::call('user:create', [
        '--username' => 'pia', '--name' => 'Pia', '--email' => 'pia@pixelfed.local',
        '--password' => bin2hex(random_bytes(24)), '--confirm_email' => '1',
    ]);
}
if (!User::whereUsername('petra')->exists()) {
    Artisan::call('user:create', [
        '--username' => 'petra', '--name' => 'Petra', '--email' => 'petra@pixelfed.local',
        '--password' => 'pixelfed-petra-pass-123', '--confirm_email' => '1',
    ]);
}
$user = User::whereUsername('petra')->firstOrFail();
$user->tokens()->where('name', 'Plamenu E2E')->where('revoked', false)->update(['revoked' => true]);
echo $user->createToken('Plamenu E2E', ['read', 'write', 'follow'])->accessToken;
