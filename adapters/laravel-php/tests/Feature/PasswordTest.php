<?php

declare(strict_types=1);

use Astrolab\Client\AutoTransport;
use Astrolab\Client\CliTransport;
use Astrolab\Client\SocketTransport;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine;
use Illuminate\Auth\Access\AuthorizationException;
use Illuminate\Contracts\Debug\ExceptionHandler;
use Psr\Log\AbstractLogger;

beforeEach(function () {
    config(['app.key' => 'base64:'.base64_encode(str_repeat('k', 32))]);
    $this->env = sys_get_temp_dir().'/astrolab-env-'.getmypid();
    mkdir($this->env);
    file_put_contents($this->env.'/.env', 'APP_NAME=x');
    app()->useEnvironmentPath($this->env);
});
afterEach(function () {
    Engine::remove($this->env);
});

function withPassword(string $password = 'correct horse'): void
{
    config(['astrolab.dashboard.password' => password_hash($password, PASSWORD_BCRYPT, ['cost' => 4])]);
    app()->forgetInstance(Settings::class);
}

it('asks for the password once there is one, and opens with it', function () {
    withPassword();

    $this->get('/astrolab/health')->assertRedirect('/astrolab/sign-in');
    $this->get('/astrolab/sign-in')->assertOk()->assertSee('type="password"', false);
    $this->post('/astrolab/sign-in', ['password' => 'wrong'])->assertStatus(422)->assertSee('That is not the password.');
    $this->get('/astrolab/health')->assertRedirect('/astrolab/sign-in');
    $this->post('/astrolab/sign-in', ['password' => 'correct horse'])->assertRedirect('/astrolab');
    $this->get('/astrolab/health')->assertOk();

    // Another password signs everyone out.
    withPassword('something else');
    $this->get('/astrolab/health')->assertRedirect('/astrolab/sign-in');
});

it('signs out of the dashboard, and of nothing else', function () {
    withPassword();
    $this->withSession(['the application' => 'its own']);
    $this->post('/astrolab/sign-in', ['password' => 'correct horse'])->assertRedirect('/astrolab');
    $this->get('/astrolab/health')->assertOk()->assertSee('Sign out');

    $this->post('/astrolab/sign-out')->assertRedirect('/astrolab/sign-in')->assertSessionHas('the application', 'its own');
    $this->get('/astrolab/health')->assertRedirect('/astrolab/sign-in');
    $this->post('/astrolab/sign-out')->assertRedirect('/astrolab/sign-in');

    // Let in without the password: there is nothing of ours to sign out of.
    app()->instance('env', 'local');
    $this->get('/astrolab/health')->assertOk()->assertDontSee('Sign out');
});

it('stops guessing after five tries', function () {
    withPassword();
    foreach (range(1, 5) as $ignored) {
        $this->post('/astrolab/sign-in', ['password' => 'wrong'])->assertStatus(422);
    }
    $this->post('/astrolab/sign-in', ['password' => 'correct horse'])->assertStatus(429);
    $this->get('/astrolab/health')->assertRedirect('/astrolab/sign-in');
});

it('takes no password that is absent, not text or not kept as a hash', function (mixed $kept, mixed $given) {
    config(['astrolab.dashboard.password' => $kept]);
    app()->forgetInstance(Settings::class);
    $this->post('/astrolab/sign-in', ['password' => $given])->assertForbidden();
    $this->get('/astrolab/health')->assertForbidden();
})->with([[null, ''], ['', ''], ['plain text', 'plain text']]);

it('says how to get in, whatever the application makes of a 403', function () {
    app(ExceptionHandler::class)->renderable(fn (Throwable $e) => abort(500));
    app(ExceptionHandler::class)->renderable(fn (AuthorizationException $e) => abort(500));

    $this->get('/astrolab')->assertForbidden()->assertSee('php artisan astrolab:password');
    $this->getJson('/astrolab/health')->assertForbidden()->assertExactJson(['message' => 'Forbidden.']);
    // The page needs them, and they hold nothing private.
    $this->get('/astrolab/assets/style')->assertOk();
});

it('keeps the hash in .env and nothing else', function () {
    $this->artisan('astrolab:password')
        ->expectsQuestion('Password for the dashboard, at least 10 characters (it is not shown as you type)', 'correct horse')
        ->expectsQuestion('The same again', 'correct horse')->assertSuccessful();
    $text = file_get_contents($this->env.'/.env');
    $kept = Dotenv\Dotenv::parse($text);
    expect($kept['APP_NAME'])->toBe('x')->and(password_verify('correct horse', $kept['ASTROLAB_PASSWORD']))->toBeTrue()
        ->and($text)->not->toContain('correct horse');

    $this->artisan('astrolab:password', ['--remove' => true])->assertSuccessful();
    expect(file_get_contents($this->env.'/.env'))->toBe("APP_NAME=x\n");
});

it('refuses a short password and two that differ', function (string $first, ?string $second) {
    $command = $this->artisan('astrolab:password')->expectsQuestion('Password for the dashboard, at least 10 characters (it is not shown as you type)', $first);
    if ($second !== null) {
        $command->expectsQuestion('The same again', $second);
    }
    $command->assertFailed();
    unset($command);
    expect(file_get_contents($this->env.'/.env'))->toBe('APP_NAME=x');
})->with([['short', null], ['long enough one', 'long enough two']]);

it('finds reports although the cache cannot be used', function () {
    $cache = Mockery::mock(Illuminate\Contracts\Cache\Repository::class);
    $cache->shouldReceive('get', 'forever', 'forget')->andThrow(new ErrorException('Permission denied'));
    $registry = new Astrolab\Reports\ReportRegistry(app(), $cache, __DIR__.'/../Fixtures/Reports');
    expect($registry->has('daily-revenue'))->toBeTrue();
    $registry->forget();
    expect($registry->has('daily-revenue'))->toBeTrue();
});

it('answers although the log cannot be written', function () {
    $broken = new class extends AbstractLogger
    {
        public function log($level, string|Stringable $message, array $context = []): void
        {
            throw new UnexpectedValueException('Permission denied');
        }
    };
    $transport = new AutoTransport(new SocketTransport($this->env.'/none.sock', 50, 50, 1024), new CliTransport(Engine::installCli($this->env)), $broken);
    expect($transport->send('version', [])->transport)->toBe('cli');
});
