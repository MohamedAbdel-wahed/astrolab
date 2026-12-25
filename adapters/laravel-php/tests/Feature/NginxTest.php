<?php

declare(strict_types=1);

use Astrolab\Support\Access;
use Astrolab\Support\Nginx;
use Astrolab\Support\Settings;
use Astrolab\Support\Sudo;
use Astrolab\Tests\Support\Engine;

beforeEach(function () {
    config(['app.key' => 'base64:'.base64_encode(str_repeat('k', 32))]);
    app()->instance('env', 'local');
    $this->dir = Engine::dir();
    mkdir($this->dir.'/sites');
    mkdir($this->dir.'/log');
});

function nginxConf(string $dir, array $sites, string $http = ''): Nginx
{
    file_put_contents($dir.'/nginx.conf', "user www-data;\n# error_log /no/comment.log;\nhttp {\n  $http\n  log_format x '{\"a\": \"\$request\"}';\n  include sites/*;\n}\n");
    foreach ($sites as $name => $text) {
        file_put_contents($dir.'/sites/'.$name, $text);
    }
    $nginx = new Nginx($dir.'/nginx.conf');
    app()->instance(Nginx::class, $nginx);

    return $nginx;
}

it('finds the log of the site whose root is this application', function () {
    $public = $this->dir.'/public';
    mkdir($public);
    symlink($public, $this->dir.'/current');
    $other = 'server { root /srv/other; error_log /var/log/nginx/other.log; }';

    $nginx = nginxConf($this->dir, ['a' => $other, 'b' => "server { listen 80; return 301 https://\$host\$request_uri; }\nserver {\n root \"{$this->dir}/current\"; # mine\n location ~ \\.php$ { error_log /x/location.log; fastcgi_param A \${b}c; }\n error_log /var/log/nginx/mine.log warn; }"]);
    expect($nginx->errorLog($public))->toBe(['file' => '/var/log/nginx/mine.log', 'own' => true]);

    // Shared with another site, or with all of them.
    $nginx = nginxConf($this->dir, ['a' => str_replace('other.log', 'mine.log', $other)]);
    expect($nginx->errorLog($public))->toBe(['file' => '/var/log/nginx/mine.log', 'own' => false]);
    $nginx = nginxConf($this->dir, ['b' => "server { root $public; }"], 'error_log /var/log/nginx/all.log;');
    expect($nginx->errorLog($public))->toBe(['file' => '/var/log/nginx/all.log', 'own' => false]);
    $nginx = nginxConf($this->dir, ['b' => 'server { include sites/*; }']); // round in circles
    expect($nginx->errorLog($public))->toBe(['file' => '/var/log/nginx/error.log', 'own' => false]);

    expect((new Nginx($this->dir.'/none.conf'))->errorLog($public))->toBeNull();
});

it('takes only a plain path', function (string $path, bool $ok) {
    expect(Nginx::isFile($path))->toBe($ok);
})->with([['/var/log/nginx/error.log', true], ['/var/log/nginx/my-site_error.log', true], ['error.log', false], ['/dev/null', false], ['/a/../b.log', false], ['/a b.log', false], ["/a\nB=1", false], ['/a$b', false], ['/var/log/', false], ['/a*', false]]);

it('makes a source of the path in .env, unless one is written out', function () {
    $of = static fn (array $config): mixed => (new Settings($config))->get('sources.nginx_error');
    expect($of(['dashboard' => ['nginx_log' => '/var/log/nginx/a.log', 'nginx_timezone' => 'Africa/Cairo'], 'sources' => []]))
        ->toBe(['kind' => 'logs', 'parser' => 'nginx_error', 'base_dir' => '/var/log/nginx', 'glob' => 'a.log*', 'timezone' => 'Africa/Cairo'])
        ->and($of(['dashboard' => ['nginx_log' => null], 'sources' => []]))->toBeNull()
        ->and($of(['dashboard' => ['nginx_log' => '/a.log'], 'sources' => ['mine' => ['parser' => 'nginx_error']]]))->toBeNull();
});

it('finds it, asks, and keeps it in .env and in the engine’s settings', function () {
    file_put_contents($this->dir.'/.env', "APP_NAME=x\nASTROLAB_NGINX_LOG=/old.log\n");
    app()->useEnvironmentPath($this->dir);
    config(['astrolab.engine.config' => $this->dir.'/astrolab.toml']);
    app()->forgetInstance(Settings::class);
    nginxConf($this->dir, ['a' => 'server { root '.public_path()."; error_log {$this->dir}/log/error.log; }"]);

    $this->artisan('astrolab:nginx')->expectsConfirmation('Show its errors on the Logs page?', 'no')->assertSuccessful();
    expect(file_get_contents($this->dir.'/.env'))->toContain('/old.log');

    $this->artisan('astrolab:nginx')->expectsConfirmation('Show its errors on the Logs page?', 'yes')->expectsOutputToContain('/logs/nginx_error')->assertSuccessful();
    expect(file_get_contents($this->dir.'/.env'))->toContain("APP_NAME=x\nASTROLAB_NGINX_LOG={$this->dir}/log/error.log\nASTROLAB_NGINX_TIMEZONE=")->not->toContain('/old.log')
        ->and(file_get_contents($this->dir.'/astrolab.toml'))->toContain('nginx_error')->toContain('error.log*');

    $this->artisan('astrolab:nginx --remove')->assertSuccessful();
    expect(file_get_contents($this->dir.'/.env'))->toBe("APP_NAME=x\n")->and(file_get_contents($this->dir.'/astrolab.toml'))->not->toContain('nginx_error');

    $this->artisan('astrolab:nginx', ['file' => 'error.log'])->assertFailed();
    app()->instance(Nginx::class, new Nginx($this->dir.'/none.conf'));
    $this->artisan('astrolab:nginx')->assertFailed();
    $this->artisan('astrolab:nginx --if-found')->doesntExpectOutputToContain('nginx')->assertSuccessful();
});

it('offers it in the menu on a server with nginx, and says what is missing', function () {
    $log = $this->dir.'/log/error.log';
    touch($log);
    nginxConf($this->dir, ['a' => 'server { root '.public_path()."; error_log $log; }"]);
    $this->get('/astrolab/health')->assertOk()->assertSee('<small>Add</small>', false)->assertSee('href="/astrolab/nginx"', false);
    $this->get('/astrolab/nginx')->assertOk()->assertSee('Finds your nginx error log')->assertSee('php artisan astrolab:nginx</pre>', false);

    chmod($log, 0);
    if (! is_readable($log)) { // root reads everything
        $user = posix_getpwuid(posix_geteuid())['name'];
        $this->get('/astrolab/nginx')->assertOk()->assertSee("php artisan astrolab:nginx --user=$user</pre>", false)->assertDontSee('setfacl');
        config(['astrolab.dashboard.nginx_log' => $log]);
        app()->forgetInstance(Settings::class);
        $this->get('/astrolab/nginx')->assertRedirect('/astrolab/logs/nginx_error');
        $this->get('/astrolab/logs/nginx_error')->assertOk()->assertSee("php artisan astrolab:nginx --user=$user</pre>", false)->assertDontSee('<small>Add</small>', false);
    }

    config(['astrolab.dashboard.nginx_log' => null]);
    app()->forgetInstance(Settings::class);
    app()->instance(Nginx::class, new Nginx($this->dir.'/none.conf'));
    $this->get('/astrolab/health')->assertDontSee('<small>Add</small>', false);
});

it('lets the website read it: shows what it runs as root, asks, and runs only that', function () {
    $sudo = new class extends Sudo
    {
        public array $ran = [];

        public bool $works = true;

        public function run(array $command): bool
        {
            $this->ran[] = implode(' ', $command);

            return $this->works;
        }

        public function has(string $tool): bool
        {
            return true;
        }
    };
    app()->instance(Sudo::class, $sudo);
    [$log, $user] = [$this->dir.'/log/error.log', posix_getpwuid(posix_geteuid())['name']];
    array_map(touch(...), [$log, $log.'.1', $log.'.2.gz', $this->dir.'/log/other.log']);
    chmod($this->dir.'/log', 0755);
    file_put_contents($this->dir.'/.env', "APP_NAME=x\n");
    app()->useEnvironmentPath($this->dir);
    config(['astrolab.engine.config' => $this->dir.'/astrolab.toml']);
    app()->forgetInstance(Settings::class);
    nginxConf($this->dir, ['a' => 'server { root '.public_path()."; error_log $log; }"]);
    $all = ["setfacl -m u:$user:r $log $log.1", "setfacl -d -m u:$user:r {$this->dir}/log"];

    $this->artisan('astrolab:nginx', ['--user' => $user])->expectsConfirmation('Show its errors on the Logs page?', 'yes')
        ->expectsOutputToContain('sudo '.$all[0])->expectsConfirmation('Run it now?', 'no')->assertSuccessful();
    expect($sudo->ran)->toBe([])->and(file_get_contents($this->dir.'/.env'))->toContain($log);

    // Shown already: only the permission is left to ask about.
    $this->artisan('astrolab:nginx', ['--user' => $user])->expectsConfirmation('Run it now?', 'yes')->assertSuccessful();
    expect($sudo->ran)->toBe($all);
    $this->artisan('astrolab:nginx', ['--user' => $user, '--no-interaction' => true])->assertSuccessful();
    expect($sudo->ran)->toBe($all);

    // A closed folder is opened first, and the first failure stops it.
    chmod($this->dir.'/log', 0700);
    [$sudo->ran, $sudo->works] = [[], false];
    $this->artisan('astrolab:nginx', ['--user' => $user])->expectsConfirmation('Run it now?', 'yes')->assertFailed();
    expect($sudo->ran)->toBe(["setfacl -m u:$user:rx {$this->dir}/log"]);

    foreach (['no-such-user-here', 'root; id', '-x'] as $bad) {
        $this->artisan('astrolab:nginx', ['--user' => $bad])->assertFailed();
    }
    expect($sudo->ran)->toHaveCount(1);
});

it('names only the files of this log', function () {
    $files = array_map(fn (string $end): string => $this->dir.'/log/site.log'.$end, ['', '.1', '.2.gz']);
    array_map(touch(...), [...$files, $this->dir.'/log/other.log']);
    foreach ([...$files, $this->dir.'/log/other.log'] as $file) {
        chmod($file, 0);
    }
    if (is_readable($files[0])) {
        $this->markTestSkipped('root reads everything');
    }
    $missing = Access::missing($files[0]);
    expect($missing['run'])->toBe("sudo setfacl -m u:{$missing['user']}:r $files[0] $files[1]")
        ->and($missing['keep'])->toBe("sudo setfacl -d -m u:{$missing['user']}:r {$this->dir}/log");
    // The live one is open and an older one is not: the engine reads neither then.
    chmod($files[0], 0644);
    expect(Access::missing($files[0])['run'])->toEndWith(":r $files[1]");
    chmod($this->dir.'/log', 0);
    expect(Access::missing($files[0])['run'])->toStartWith("sudo setfacl -m u:{$missing['user']}:rx {$this->dir}/log\n");
    chmod($this->dir.'/log', 0755);
});

it('says nothing is missing for a file that can be read or is not there', function () {
    touch($this->dir.'/log/a.log');
    expect(Access::missing($this->dir.'/log/a.log'))->toBeNull()->and(Access::missing($this->dir.'/log/b.log'))->toBeNull();
});
