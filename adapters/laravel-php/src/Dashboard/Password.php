<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Support\Settings;
use Illuminate\Contracts\Session\Session;

/**
 * The dashboard's own password, for an application whose login it cannot use: there is none, or the
 * people who may look log in through another guard, cookie or address. Only its hash is kept, in .env.
 */
final class Password
{
    public const MIN_LENGTH = 10;

    private const KEY = 'astrolab.signed_in';

    public function __construct(private readonly Settings $settings) {}

    /** The hash, or null when there is none. Anything that is not a hash counts as none. */
    private function hash(): ?string
    {
        $hash = $this->settings->get('dashboard.password');

        return is_string($hash) && password_get_info($hash)['algo'] !== null ? $hash : null;
    }

    public function isSet(): bool
    {
        return $this->hash() !== null;
    }

    public function signIn(Session $session, string $password): bool
    {
        $hash = $this->hash();
        if ($hash === null || ! password_verify($password, $hash)) {
            return false;
        }
        $session->migrate(true);
        $session->put(self::KEY, hash('sha256', $hash));

        return true;
    }

    /** Out of the dashboard only: whoever is logged in to the application stays so. */
    public function signOut(Session $session): void
    {
        $session->forget(self::KEY);
        $session->migrate(true);
    }

    /** A new password signs everyone out: the session names the one it was given for. */
    public function signedIn(Session $session): bool
    {
        $hash = $this->hash();
        $mark = $session->get(self::KEY);

        return $hash !== null && is_string($mark) && hash_equals(hash('sha256', $hash), $mark);
    }
}
