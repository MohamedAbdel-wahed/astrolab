<?php

namespace Tests\Feature;

use Astrolab\Facades\Astrolab;
use Tests\TestCase;

class GatingTest extends TestCase
{
    public function test_outside_the_local_environment_the_dashboard_is_forbidden(): void
    {
        $this->get('/astrolab')->assertForbidden();
    }

    public function test_in_the_local_environment_a_guest_sees_the_dashboard(): void
    {
        $this->app['env'] = 'local';
        Astrolab::fake()->fakeResult([]);

        $this->get('/astrolab')->assertOk();
    }

    public function test_a_disabled_dashboard_does_not_exist(): void
    {
        $this->app['env'] = 'local';
        config(['astrolab.dashboard.enabled' => false]);

        $this->get('/astrolab')->assertNotFound();
    }

    public function test_the_root_redirects_to_the_dashboard(): void
    {
        $this->get('/')->assertRedirect('/astrolab');
    }
}
