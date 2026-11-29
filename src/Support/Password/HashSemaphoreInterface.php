<?php

declare(strict_types=1);

namespace App\Support\Password;

use App\Exception\ServerBusyException;

/**
 * 비밀번호 해시 동시 실행 제한(세마포어) 계약.
 *
 * Argon2id 는 해시 1건마다 memory_cost 만큼 메모리를 쓴다. 동시 로그인이 몰리면 CPU 보다
 * 메모리가 먼저 포화되므로, 동시에 돌 수 있는 해시 작업 수를 슬롯 개수로 제한한다.
 */
interface HashSemaphoreInterface
{
    /**
     * 슬롯을 하나 점유한 채 작업을 실행하고, 끝나면(예외 포함) 슬롯을 반납한다.
     *
     * @template T
     *
     * @param callable(): T $work
     *
     * @return T
     *
     * @throws ServerBusyException 대기 시간 안에 슬롯을 얻지 못한 경우
     */
    public function run(callable $work): mixed;
}
