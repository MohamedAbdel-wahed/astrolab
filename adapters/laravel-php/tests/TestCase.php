<?php

declare(strict_types=1);

namespace Astrolab\Tests;

use Astrolab\AstrolabServiceProvider;
use Orchestra\Testbench\TestCase as Orchestra;

abstract class TestCase extends Orchestra
{
    protected function getPackageProviders($app): array
    {
        return [AstrolabServiceProvider::class];
    }

    protected function defineEnvironment($app): void
    {
        $storage = sys_get_temp_dir().'/astrolab-tests-'.getmypid();
        $app['config']->set('astrolab.engine.binary', $storage.'/bin/astrolab');
        $app['config']->set('astrolab.engine.socket', $storage.'/a.sock');
        // Inside the temporary storage, so a test that runs astrolab:install cannot leave an
        // astrolab.toml in the testbench skeleton and change what LATER tests pass as --config.
        $app['config']->set('astrolab.engine.config', $storage.'/astrolab.toml');
        $app['config']->set('astrolab.storage.root', $storage);
        $app['config']->set('astrolab.storage.export_dir', $storage.'/exports');
        $app['config']->set('astrolab.reports.path', __DIR__.'/Fixtures/Reports');
        $app['config']->set('astrolab.cache.store', 'array');
        $app['config']->set('astrolab.schedule.enabled', true);
        // The package declares no currency; the reports of the fixtures count money.
        $app['config']->set('astrolab.sources.events.money', ['amount' => ['currency' => 'EGP', 'scale' => 2]]);
        // doctor FAILS on a log source whose directory is missing: keep it inside the temporary storage.
        $app['config']->set('astrolab.sources.app_log.base_dir', $storage);
    }
}
