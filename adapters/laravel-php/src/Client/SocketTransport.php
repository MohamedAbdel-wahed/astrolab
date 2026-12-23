<?php

declare(strict_types=1);

namespace Astrolab\Client;

use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\ProtocolError;
use Astrolab\Exceptions\ResultTooLarge;
use Astrolab\Support\Json;
use Astrolab\Support\Quiet;

/**
 * Talks to the `astrolab daemon` over a Unix domain socket, one connection per request.
 */
final class SocketTransport implements Transport
{
    public function __construct(
        private readonly string $socketPath,
        private readonly int $connectTimeoutMs = 250,
        private readonly int $readTimeoutMs = 6_000,
        private readonly int $maxResponseBytes = 8_388_608,
        private readonly int $maintenanceTimeoutMs = 3_600_000,
    ) {}

    public function send(string $op, array $payload): Response
    {
        // Encode first: an oversized request is refused before touching the socket at all.
        $id = Protocol::newId();
        $frame = Protocol::frame(Protocol::encodeRequest($op, $payload, $id));

        // sun_path is 108 bytes on Linux (104 on macOS). Say so instead of failing mysteriously.
        if (strlen($this->socketPath) > 103) {
            throw new EngineUnavailable('Socket path is longer than the OS limit for Unix sockets; shorten astrolab.engine.socket.');
        }

        $errno = 0;
        $errstr = '';
        $path = $this->socketPath;
        $timeout = max(0.001, $this->connectTimeoutMs / 1000);
        $stream = Quiet::call(static function () use ($path, &$errno, &$errstr, $timeout) {
            return stream_socket_client('unix://'.$path, $errno, $errstr, $timeout);
        });
        if ($stream === false) {
            throw new EngineUnavailable(sprintf('Cannot connect to the Astrolab daemon socket (errno %d).', $errno));
        }

        try {
            $timeoutMs = in_array($op, Protocol::MAINTENANCE, true) ? $this->maintenanceTimeoutMs : $this->readTimeoutMs;
            stream_set_timeout($stream, intdiv($timeoutMs, 1000), ($timeoutMs % 1000) * 1000);

            $this->writeAll($stream, $frame);
            $header = $this->readExactly($stream, 4, true);
            $length = unpack('N', $header)[1];

            if ($length > $this->maxResponseBytes) {
                // Never read an attacker- or bug-sized body into memory.
                throw new ResultTooLarge(sprintf('Daemon announced a %d byte response; the configured cap is %d.', $length, $this->maxResponseBytes), 'result_too_large');
            }

            $body = $this->readExactly($stream, $length, true);
        } finally {
            fclose($stream);
        }

        $result = Protocol::parseEnvelope(Json::decode($body), $id);

        return new Response($result, 'socket');
    }

    /**
     * @param  resource  $stream
     */
    private function writeAll($stream, string $data): void
    {
        $total = strlen($data);
        $written = 0;
        while ($written < $total) {
            $n = Quiet::call(static fn () => fwrite($stream, substr($data, $written)));
            if ($n === false || $n === 0) {
                throw new EngineUnavailable('Lost the daemon connection while sending the request.', requestMayHaveBeenDelivered: $written > 0);
            }
            $written += $n;
        }
    }

    /**
     * @param  resource  $stream
     */
    private function readExactly($stream, int $length, bool $requestSent): string
    {
        $buffer = '';
        while (strlen($buffer) < $length) {
            $chunk = fread($stream, min(65_536, $length - strlen($buffer)));
            if ($chunk === false || $chunk === '') {
                $meta = stream_get_meta_data($stream);
                throw new EngineUnavailable(
                    ($meta['timed_out'] ?? false)
                        ? 'The Astrolab daemon did not answer within the read timeout.'
                        : 'The Astrolab daemon closed the connection before a full response arrived.',
                    requestMayHaveBeenDelivered: $requestSent,
                );
            }
            $buffer .= $chunk;
        }

        if ($length === 0) {
            throw new ProtocolError('Daemon sent an empty frame.');
        }

        return $buffer;
    }
}
