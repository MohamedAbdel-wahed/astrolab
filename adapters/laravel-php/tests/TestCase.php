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
        $app['config']->set('astrolab.storage.root', $storage);
        $app['config']->set('astrolab.storage.export_dir', $storage.'/exports');
        $app['config']->set('astrolab.reports.path', __DIR__.'/Fixtures/Reports');
        $app['config']->set('astrolab.cache.store', 'array');
        $app['config']->set('astrolab.schedule.enabled', true);
    }
}
