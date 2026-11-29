<?php

declare(strict_types=1);

namespace App\Support\Password;

use App\Exception\ServerBusyException;

/**
 * 인메모리 세마포어 — 테스트·무-Redis 환경용. 프로세스 안에서만 점유 수를 센다.
 *
 * 대기하지 않고 한도를 넘으면 즉시 거절한다. 운영에서는 RedisHashSemaphore 로 교체한다
 * (컨테이너 바인딩만 변경).
 */
final class InMemoryHashSemaphore implements HashSemaphoreInterface
{
    private int $active = 0;

    public function __construct(private readonly int $maxConcurrency)
    {
    }

    public function run(callable $work): mixed
    {
        if ($this->active >= $this->maxConcurrency) {
            throw new ServerBusyException();
        }

        $this->active++;
        try {
            return $work();
        } finally {
            $this->active--;
        }
    }
}
